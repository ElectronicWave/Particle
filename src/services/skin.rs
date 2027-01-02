use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Error};
use elemental::{
    core::{
        auth::{
            accounts::AccountId,
            credential::CredentialKind,
            texture::{SkinModel, TextureType},
        },
        http::SwappableClient,
    },
    launcher::{AccountStore, SelectedSkin, SkinEntry, SkinId, SkinStore},
};
use ratail::{Redraw, Snapshot, Task, TaskCache};
use tokio::sync::Mutex as AsyncMutex;

use crate::widgets::{
    png::PngImage,
    skin::{SkinPreview, SkinView},
};

use super::{Notifier, RetryGate, ensure_cached, fetch_texture};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkinState {
    pub account_id: AccountId,
    pub entries: Vec<SkinEntry>,
    pub selected: Option<SelectedSkin>,
    pub online: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewSource {
    Profile,
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountPreview {
    pub image: Option<PngImage>,
    pub model: Option<SkinModel>,
    pub source: PreviewSource,
    /// Texture kinds the account advertises as uploadable.
    ///
    /// `None` means the profile could not be read, so callers should not
    /// treat the account as read-only.
    pub uploadable: Option<Vec<TextureType>>,
    /// Non-fatal profile error when falling back to local preview.
    pub profile_error: Option<String>,
}

pub struct SkinService {
    store: Arc<SkinStore>,
    accounts: Arc<AccountStore>,
    /// Read-only list query; write operations run independently and emit errors via `notifier`.
    state: Task<SkinState, Error>,
    write_lock: Arc<AsyncMutex<()>>,
    previews: TaskCache<AccountId, AccountPreview, Error>,
    textures: TaskCache<SkinTextureKey, PngImage, Error>,
    preview_retry: RetryGate<AccountId>,
    texture_retry: RetryGate<SkinTextureKey>,
    http_client: SwappableClient,
    notifier: Notifier,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SkinTextureKey(PathBuf, bool, bool);

fn texture_key(path: &Path, model: SkinModel, view: SkinView) -> SkinTextureKey {
    SkinTextureKey(
        path.to_owned(),
        model == SkinModel::Slim,
        view == SkinView::Full,
    )
}

impl SkinService {
    pub(super) fn new(
        store: Arc<SkinStore>,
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
            textures: TaskCache::new(&redraw),
            preview_retry: RetryGate::new(),
            texture_retry: RetryGate::new(),
            http_client,
            notifier,
        }
    }

    pub fn snapshot(&self) -> Arc<Snapshot<SkinState, Error>> {
        self.state.snapshot()
    }

    pub fn evict_preview(&self, account_id: AccountId) {
        self.previews.remove(&account_id);
    }

    pub fn load(&self, account_id: AccountId) {
        let store = self.store.clone();
        let accounts = self.accounts.clone();
        self.state.spawn_latest(move || async move {
            load_skin_state(&store, &accounts, account_id).await
        });
    }

    fn run_write<F, Fut>(&self, account_id: AccountId, op: F)
    where
        F: FnOnce(Arc<SkinStore>, Arc<AccountStore>) -> Fut + Send + 'static,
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
                        load_skin_state(&store, &accounts, account_id).await
                    });
                }
                Err(error) => notifier.error(format!("{error:#}")),
            }
        });
    }

    /// Imports a skin PNG after validating dimensions and automatically inferring Classic/Slim.
    pub fn import(&self, account_id: AccountId, name: String, path: PathBuf) {
        self.run_write(account_id, move |store, _| async move {
            let bytes = tokio::fs::read(&path).await?;
            let bytes_for_infer = bytes.clone();
            let model =
                tokio::task::spawn_blocking(move || SkinPreview::infer_model(&bytes_for_infer))
                    .await
                    .context("skin model inference worker failed")??;
            store.import(name, bytes, model).await?;
            Ok(())
        });
    }

    pub fn remove(&self, account_id: AccountId, skin_id: SkinId) {
        self.previews.clear();
        self.textures.clear();
        self.run_write(account_id, move |store, _| async move {
            store.remove(skin_id).await?;
            Ok(())
        });
    }

    pub fn choose(&self, account_id: AccountId, skin_id: SkinId, model: SkinModel) {
        self.previews.remove(&account_id);
        self.run_write(account_id, move |store, accounts| async move {
            let account = accounts.account(account_id).await?;
            let credential = account.credential();
            if credential.kind == CredentialKind::Legacy {
                store.select(account_id, skin_id, model).await?;
            } else {
                let uploadable = accounts.textures(account_id).await?.uploadable;
                if !uploadable.contains(&TextureType::Skin) {
                    anyhow::bail!("account does not allow skin uploads");
                }
                store.upload(&accounts, account_id, skin_id, model).await?;
            }
            Ok(())
        });
    }

    pub fn set_model(&self, account_id: AccountId, skin_id: SkinId, model: SkinModel) {
        self.previews.clear();
        self.run_write(account_id, move |store, _| async move {
            store.set_model(skin_id, model).await?;
            if let Some(selected) = store.selected(account_id).await?
                && selected.asset.id == skin_id
            {
                store.select(account_id, skin_id, model).await?;
            }
            Ok(())
        });
    }

    pub fn rename(&self, account_id: AccountId, skin_id: SkinId, name: String) {
        self.run_write(account_id, move |store, _| async move {
            store.rename(skin_id, name).await?;
            Ok(())
        });
    }

    pub fn clear(&self, account_id: AccountId) {
        self.previews.remove(&account_id);
        self.run_write(account_id, move |store, accounts| async move {
            let account = accounts.account(account_id).await?;
            if account.credential().kind != CredentialKind::Legacy {
                accounts.delete_skin(account_id).await?;
            }
            store.clear_selection(account_id).await?;
            Ok(())
        });
    }

    /// Loads the skin an account actually wears.
    pub fn preview(&self, account_id: AccountId) -> Task<AccountPreview, Error> {
        let store = self.store.clone();
        let accounts = self.accounts.clone();
        let http_client = self.http_client.clone();
        ensure_cached(
            &self.previews,
            &self.preview_retry,
            account_id,
            move || async move { load_preview(&store, &accounts, &http_client, account_id).await },
        )
    }

    pub fn preview_snapshot(
        &self,
        account_id: AccountId,
    ) -> Option<Arc<Snapshot<AccountPreview, Error>>> {
        self.previews.snapshot(&account_id)
    }

    pub fn preview_texture(
        &self,
        path: &Path,
        model: SkinModel,
        view: SkinView,
    ) -> Task<PngImage, Error> {
        let key = texture_key(path, model, view);
        let path = path.to_owned();
        ensure_cached(
            &self.textures,
            &self.texture_retry,
            key,
            move || async move {
                tokio::task::spawn_blocking(move || SkinPreview::from_path(&path, model, view))
                    .await
                    .context("skin preview worker failed")?
            },
        )
    }

    pub fn preview_texture_snapshot(
        &self,
        path: &Path,
        model: SkinModel,
        view: SkinView,
    ) -> Option<Arc<Snapshot<PngImage, Error>>> {
        self.textures.snapshot(&texture_key(path, model, view))
    }
}

async fn load_skin_state(
    store: &SkinStore,
    accounts: &AccountStore,
    account_id: AccountId,
) -> Result<SkinState, Error> {
    let online = accounts
        .account(account_id)
        .await
        .map(|account| account.credential().kind != CredentialKind::Legacy)
        .unwrap_or(false);
    Ok(SkinState {
        account_id,
        entries: store.list().await?,
        selected: store.selected(account_id).await?,
        online,
    })
}

async fn load_preview(
    store: &SkinStore,
    accounts: &AccountStore,
    http_client: &SwappableClient,
    account_id: AccountId,
) -> Result<AccountPreview, Error> {
    let account = accounts.account(account_id).await?;
    let credential = account.credential();
    if credential.kind != CredentialKind::Legacy {
        match profile_preview(http_client, accounts, account_id).await {
            Ok(preview) => return Ok(preview),
            Err(error) => {
                if let Some(mut local) = local_preview(store, account_id).await? {
                    local.profile_error = Some(format!("{error:#}"));
                    return Ok(local);
                }
                return Err(error);
            }
        }
    }

    Ok(local_preview(store, account_id)
        .await?
        .unwrap_or(AccountPreview {
            image: None,
            model: None,
            source: PreviewSource::Local,
            uploadable: None,
            profile_error: None,
        }))
}

async fn profile_preview(
    http_client: &SwappableClient,
    accounts: &AccountStore,
    account_id: AccountId,
) -> Result<AccountPreview, Error> {
    let textures = accounts.textures(account_id).await?;
    let uploadable = Some(textures.uploadable);
    let Some(skin) = textures.skin else {
        return Ok(AccountPreview {
            image: None,
            model: None,
            source: PreviewSource::Profile,
            uploadable,
            profile_error: None,
        });
    };

    let bytes = fetch_texture(http_client, &skin.url).await?;
    let model = skin.model;
    let image =
        tokio::task::spawn_blocking(move || SkinPreview::from_png(&bytes, model, SkinView::Head))
            .await
            .context("skin decode worker failed")??;

    Ok(AccountPreview {
        image: Some(image),
        model: Some(model),
        source: PreviewSource::Profile,
        uploadable,
        profile_error: None,
    })
}

async fn local_preview(
    store: &SkinStore,
    account_id: AccountId,
) -> Result<Option<AccountPreview>, Error> {
    let Some(selected) = store.selected(account_id).await? else {
        return Ok(None);
    };

    let bytes = tokio::fs::read(&selected.path).await?;
    let model = selected.model;
    let image =
        tokio::task::spawn_blocking(move || SkinPreview::from_png(&bytes, model, SkinView::Head))
            .await
            .context("skin decode worker failed")??;

    Ok(Some(AccountPreview {
        image: Some(image),
        model: Some(model),
        source: PreviewSource::Local,
        uploadable: None,
        profile_error: None,
    }))
}
