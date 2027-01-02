use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Error};
use elemental::{
    core::{
        auth::{
            accounts::AccountId, authorizers::microsoft::MICROSOFT_AUTHORIZER_ID,
            credential::CredentialKind, texture::TextureType,
        },
        http::SwappableClient,
    },
    launcher::{AccountStore, CapeEntry, CapeId, CapeStore, SelectedCape},
};
use ratail::{Redraw, Snapshot, Task, TaskCache};
use tokio::sync::Mutex as AsyncMutex;

use super::{Notifier, RetryGate, ensure_cached, fetch_texture};
use crate::widgets::{cape::CapePreview, png::PngImage};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapeAccountKind {
    Local,
    Online,
    Microsoft,
}

impl CapeAccountKind {
    pub fn from_account(authorizer: &str, legacy: bool) -> Self {
        if authorizer == MICROSOFT_AUTHORIZER_ID {
            Self::Microsoft
        } else if legacy {
            Self::Local
        } else {
            Self::Online
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnlineCape {
    pub id: Option<String>,
    pub alias: Option<String>,
    pub url: String,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapeState {
    pub account_id: AccountId,
    pub entries: Vec<CapeEntry>,
    pub selected: Option<SelectedCape>,
    pub kind: CapeAccountKind,
    pub online: Vec<OnlineCape>,
}

impl CapeState {
    pub fn selectable_online(&self) -> impl Iterator<Item = &OnlineCape> {
        self.online.iter().filter(|cape| cape.id.is_some())
    }
}

pub struct CapeService {
    store: Arc<CapeStore>,
    accounts: Arc<AccountStore>,
    /// Read-only list query; write operations run independently and emit errors via `notifier`.
    state: Task<CapeState, Error>,
    write_lock: Arc<AsyncMutex<()>>,
    previews: TaskCache<String, PngImage, Error>,
    preview_retry: RetryGate<String>,
    http_client: SwappableClient,
    notifier: Notifier,
}

impl CapeService {
    pub(super) fn new(
        store: Arc<CapeStore>,
        accounts: Arc<AccountStore>,
        http_client: SwappableClient,
        redraw: Redraw,
        notifier: Notifier,
    ) -> Self {
        Self {
            store,
            accounts,
            state: Task::with_redraw(&redraw),
            write_lock: Arc::new(AsyncMutex::new(())),
            previews: TaskCache::new(&redraw),
            preview_retry: RetryGate::new(),
            http_client,
            notifier,
        }
    }

    pub fn snapshot(&self) -> Arc<Snapshot<CapeState, Error>> {
        self.state.snapshot()
    }

    pub fn load(&self, account_id: AccountId) {
        let store = self.store.clone();
        let accounts = self.accounts.clone();
        self.state.spawn_latest(move || async move {
            load_cape_state(&store, &accounts, account_id).await
        });
    }

    fn run_write<F, Fut>(&self, account_id: AccountId, op: F)
    where
        F: FnOnce(Arc<CapeStore>, Arc<AccountStore>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<(), Error>> + Send + 'static,
    {
        let store = self.store.clone();
        let accounts = self.accounts.clone();
        let state = self.state.clone();
        let write_lock = self.write_lock.clone();
        let notifier = self.notifier.clone();
        tokio::spawn(async move {
            let _guard = write_lock.lock().await;
            match op(store.clone(), accounts.clone()).await {
                Ok(()) => {
                    state.spawn_latest(move || async move {
                        load_cape_state(&store, &accounts, account_id).await
                    });
                }
                Err(error) => notifier.error(format!("{error:#}")),
            }
        });
    }

    pub fn import(&self, account_id: AccountId, name: String, path: PathBuf) {
        self.run_write(account_id, move |store, _| async move {
            let bytes = tokio::fs::read(&path).await?;
            let bytes_check = bytes.clone();
            tokio::task::spawn_blocking(move || CapePreview::validate_png(&bytes_check))
                .await
                .context("cape validation worker failed")??;
            store.import(name, bytes).await?;
            Ok(())
        });
    }

    pub fn rename(&self, account_id: AccountId, cape_id: CapeId, name: String) {
        self.run_write(account_id, move |store, _| async move {
            store.rename(cape_id, name).await?;
            Ok(())
        });
    }

    pub fn remove(&self, account_id: AccountId, cape_id: CapeId) {
        self.previews.clear();
        self.run_write(account_id, move |store, _| async move {
            store.remove(cape_id).await?;
            Ok(())
        });
    }

    pub fn choose(&self, account_id: AccountId, cape_id: CapeId) {
        self.run_write(account_id, move |store, accounts| async move {
            let account = accounts.account(account_id).await?;
            let credential = account.credential();
            match cape_kind(account.authorizer_id(), credential.kind) {
                CapeAccountKind::Microsoft => {}
                CapeAccountKind::Local => store.select(account_id, cape_id).await?,
                CapeAccountKind::Online => {
                    upload_online_cape(&store, &accounts, account_id, cape_id).await?;
                }
            }
            Ok(())
        });
    }

    pub fn select_online(&self, account_id: AccountId, cape_id: Option<String>) {
        self.run_write(account_id, move |_, accounts| async move {
            let account = accounts.account(account_id).await?;
            let credential = account.credential();
            if cape_kind(account.authorizer_id(), credential.kind) == CapeAccountKind::Microsoft {
                accounts.select_cape(account_id, cape_id).await?;
            }
            Ok(())
        });
    }

    pub fn clear(&self, account_id: AccountId) {
        self.run_write(account_id, move |store, accounts| async move {
            let account = accounts.account(account_id).await?;
            let credential = account.credential();
            match cape_kind(account.authorizer_id(), credential.kind) {
                CapeAccountKind::Microsoft => {
                    accounts.select_cape(account_id, None).await?;
                }
                CapeAccountKind::Online => {
                    accounts.delete_cape(account_id).await?;
                    store.clear_selection(account_id).await?;
                }
                CapeAccountKind::Local => {
                    store.clear_selection(account_id).await?;
                }
            }
            Ok(())
        });
    }

    pub fn preview_online(&self, url: &str) -> Task<PngImage, Error> {
        let http_client = self.http_client.clone();
        let key = url.to_owned();
        let url = key.clone();
        ensure_cached(
            &self.previews,
            &self.preview_retry,
            key,
            move || async move {
                let bytes = fetch_texture(&http_client, &url).await?;
                tokio::task::spawn_blocking(move || CapePreview::from_png(&bytes))
                    .await
                    .context("cape decode worker failed")?
            },
        )
    }

    pub fn preview_online_snapshot(&self, url: &str) -> Option<Arc<Snapshot<PngImage, Error>>> {
        self.previews.snapshot(&url.to_owned())
    }

    pub fn preview_local(&self, path: &Path) -> Task<PngImage, Error> {
        let key = path.to_string_lossy().into_owned();
        let path = path.to_owned();
        ensure_cached(
            &self.previews,
            &self.preview_retry,
            key,
            move || async move {
                tokio::task::spawn_blocking(move || CapePreview::from_path(&path))
                    .await
                    .context("cape preview worker failed")?
            },
        )
    }

    pub fn preview_local_snapshot(&self, path: &Path) -> Option<Arc<Snapshot<PngImage, Error>>> {
        self.previews.snapshot(&path.to_string_lossy().into_owned())
    }
}

async fn upload_online_cape(
    store: &CapeStore,
    accounts: &AccountStore,
    account_id: AccountId,
    cape_id: CapeId,
) -> Result<(), Error> {
    let uploadable = accounts.textures(account_id).await?.uploadable;
    if !uploadable.contains(&TextureType::Cape) {
        anyhow::bail!("account does not allow cape uploads");
    }
    let Some(entry) = store
        .list()
        .await?
        .into_iter()
        .find(|entry| entry.asset.id == cape_id)
    else {
        anyhow::bail!("cape {cape_id} is no longer in the local library");
    };
    let bytes = tokio::fs::read(&entry.path).await?;
    accounts.upload_cape(account_id, bytes).await?;
    store.select(account_id, cape_id).await?;
    Ok(())
}

async fn load_cape_state(
    store: &CapeStore,
    accounts: &AccountStore,
    account_id: AccountId,
) -> Result<CapeState, Error> {
    let account = accounts.account(account_id).await?;
    let credential = account.credential();
    let kind = cape_kind(account.authorizer_id(), credential.kind);
    let online = match kind {
        CapeAccountKind::Microsoft => accounts
            .textures(account_id)
            .await?
            .capes
            .into_iter()
            .map(|cape| OnlineCape {
                id: cape.id,
                alias: cape.alias,
                url: cape.url,
                active: cape.active,
            })
            .collect(),
        CapeAccountKind::Local | CapeAccountKind::Online => Vec::new(),
    };

    Ok(CapeState {
        account_id,
        entries: store.list().await?,
        selected: store.selected(account_id).await?,
        kind,
        online,
    })
}

fn cape_kind(authorizer: &str, credential: CredentialKind) -> CapeAccountKind {
    CapeAccountKind::from_account(authorizer, credential == CredentialKind::Legacy)
}
