use std::sync::{Arc, Mutex};

use anyhow::Error;
use elemental::{
    core::{
        auth::{
            accounts::{Account, AccountId},
            authorizers::{
                microsoft::{MICROSOFT_AUTHORIZER_ID, MicrosoftAuthorizer},
                offline::{OFFLINE_AUTHORIZER_ID, OfflineAuthorizer},
                yggdrasil::{YGGDRASIL_AUTHORIZER_ID, YggdrasilAuthorizer},
            },
            credential::CredentialKind,
        },
        http::SwappableClient,
    },
    launcher::{AccountStore, CapeStore, SkinStore, YggdrasilSiteId, YggdrasilSiteMetadata},
};
use ratail::{Redraw, Task};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::AbortHandle;

use crate::{
    app::lock_mutex,
    services::{CapeService, Notifier, SkinService, fetch_texture},
    t,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSummary {
    pub id: AccountId,
    pub name: String,
    pub authorizer: String,
    pub local: bool,
    pub needs_refresh: bool,
    pub auth_server: Option<String>,
    pub server_name: Option<String>,
}

impl AccountSummary {
    pub fn authorizer_label(&self) -> String {
        authorizer_label(&self.authorizer, self.local, self.server_name.as_deref())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountState {
    pub accounts: Vec<AccountSummary>,
    pub selected: Option<AccountId>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum AuthorizationState {
    #[default]
    Idle,
    Starting,
    Awaiting {
        verification_uri: String,
        user_code: String,
    },
}

struct ActiveAuth {
    abort: Option<AbortHandle>,
}

pub struct AccountService {
    store: Arc<AccountStore>,
    skin_store: Arc<SkinStore>,
    cape_store: Arc<CapeStore>,
    skins: Arc<SkinService>,
    capes: Arc<CapeService>,
    http_client: SwappableClient,
    /// Read-only list query cache; mutations run independently and refresh via `spawn_latest`.
    state: Task<AccountState, Error>,
    write_lock: Arc<AsyncMutex<()>>,
    active_auth: Arc<Mutex<Option<ActiveAuth>>>,
    auth_error: Arc<Mutex<Option<String>>>,
    authorization: Arc<Mutex<AuthorizationState>>,
    redraw: Redraw,
    notifier: Notifier,
}

impl AccountService {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        store: Arc<AccountStore>,
        skin_store: Arc<SkinStore>,
        cape_store: Arc<CapeStore>,
        skins: Arc<SkinService>,
        capes: Arc<CapeService>,
        http_client: SwappableClient,
        redraw: Redraw,
        notifier: Notifier,
    ) -> Self {
        Self {
            store,
            skin_store,
            cape_store,
            skins,
            capes,
            http_client,
            state: Task::with_redraw(&redraw),
            write_lock: Arc::new(AsyncMutex::new(())),
            active_auth: Arc::new(Mutex::new(None)),
            auth_error: Arc::new(Mutex::new(None)),
            authorization: Arc::new(Mutex::new(AuthorizationState::default())),
            redraw,
            notifier,
        }
    }

    pub fn state(&self) -> Task<AccountState, Error> {
        self.state.clone()
    }

    pub fn is_running(&self) -> bool {
        lock_mutex(&self.active_auth).is_some()
    }

    pub fn auth_error(&self) -> Option<String> {
        lock_mutex(&self.auth_error).clone()
    }

    pub fn load(&self) -> bool {
        let store = self.store.clone();
        self.state.spawn_once(move || async move {
            load_account_state(&store, SiteMetadataPolicy::Cached).await
        })
    }

    pub fn refresh(&self) {
        let store = self.store.clone();
        self.state.spawn_latest(move || async move {
            load_account_state(&store, SiteMetadataPolicy::Refresh).await
        });
    }

    fn reload_cached_latest(state: &Task<AccountState, Error>, store: Arc<AccountStore>) {
        state.spawn_latest(move || async move {
            load_account_state(&store, SiteMetadataPolicy::Cached).await
        });
    }

    pub fn refresh_account(&self, account_id: AccountId) {
        let store = self.store.clone();
        let skins = self.skins.clone();
        let state = self.state.clone();
        let write_lock = self.write_lock.clone();
        let notifier = self.notifier.clone();
        tokio::spawn(async move {
            let _guard = write_lock.lock().await;
            match store.refresh(account_id).await {
                Ok(_) => {
                    skins.evict_preview(account_id);
                    let refresh_store = store.clone();
                    state.spawn_latest(move || async move {
                        load_account_state(&refresh_store, SiteMetadataPolicy::Refresh).await
                    });
                }
                Err(error) => {
                    notifier.error(format!("{error:#}"));
                }
            }
        });
    }

    pub fn authorization(&self) -> AuthorizationState {
        lock_mutex(&self.authorization).clone()
    }

    pub fn sign_in_offline(&self, username: String) -> bool {
        let username = username.trim().to_owned();
        !username.is_empty()
            && self.spawn_sign_in(
                None,
                SignInKind::Offline(OfflineAuthorizer { username }),
                false,
            )
    }

    pub fn sign_in_microsoft(&self, client_id: String) -> bool {
        self.sign_in_microsoft_inner(None, client_id)
    }

    pub fn relogin_microsoft(&self, old_id: AccountId, client_id: String) -> bool {
        self.sign_in_microsoft_inner(Some(old_id), client_id)
    }

    fn try_claim_auth(&self) -> bool {
        let mut guard = lock_mutex(&self.active_auth);
        if guard.is_some() {
            return false;
        }
        *guard = Some(ActiveAuth { abort: None });
        *lock_mutex(&self.auth_error) = None;
        true
    }

    fn set_auth_abort(&self, handle: AbortHandle) {
        if let Some(active) = lock_mutex(&self.active_auth).as_mut() {
            active.abort = Some(handle);
        }
    }

    fn sign_in_microsoft_inner(&self, old_id: Option<AccountId>, client_id: String) -> bool {
        let client_id = client_id.trim().to_owned();
        if client_id.is_empty() || !self.try_claim_auth() {
            return false;
        }

        let store = self.store.clone();
        let skin_store = self.skin_store.clone();
        let cape_store = self.cape_store.clone();
        let skins = self.skins.clone();
        let capes = self.capes.clone();
        let http_client = self.http_client.clone();
        let state = self.state.clone();
        let write_lock = self.write_lock.clone();
        let active_auth = self.active_auth.clone();
        let auth_error = self.auth_error.clone();
        let prompt = self.authorization.clone();
        let redraw = self.redraw.clone();
        let notifier = self.notifier.clone();
        *lock_mutex(&prompt) = AuthorizationState::Starting;
        self.redraw.trigger();

        let handle = tokio::spawn(async move {
            let handler_prompt = prompt.clone();
            let handler_redraw = redraw.clone();
            let authorizer =
                MicrosoftAuthorizer::new(client_id, move |verification_uri, user_code| {
                    *lock_mutex(&handler_prompt) = AuthorizationState::Awaiting {
                        verification_uri,
                        user_code,
                    };
                    handler_redraw.trigger();
                    Ok(())
                })
                .with_http_client(http_client.clone());

            let result: anyhow::Result<()> = async {
                let account = store.sign_in(&authorizer).await.map_err(Error::from)?;
                let _guard = write_lock.lock().await;
                finish_sign_in(
                    &store,
                    &skin_store,
                    &cape_store,
                    &skins,
                    &capes,
                    &http_client,
                    old_id,
                    &account,
                    true,
                )
                .await
            }
            .await;

            *lock_mutex(&prompt) = AuthorizationState::Idle;
            *lock_mutex(&active_auth) = None;
            match result {
                Ok(()) => Self::reload_cached_latest(&state, store),
                Err(error) => {
                    let message = format!("{error:#}");
                    *lock_mutex(&auth_error) = Some(message.clone());
                    notifier.error(message);
                }
            }
            redraw.trigger();
        });
        self.set_auth_abort(handle.abort_handle());
        true
    }

    pub fn sign_in_yggdrasil(&self, base_url: String, username: String, password: String) -> bool {
        let Some(authorizer) =
            yggdrasil_authorizer(base_url, username, password, self.http_client.clone())
        else {
            return false;
        };
        self.spawn_sign_in(None, SignInKind::Yggdrasil(authorizer), true)
    }

    pub fn sign_in_local_yggdrasil(&self, username: String) -> bool {
        let username = username.trim().to_owned();
        !username.is_empty()
            && self.spawn_sign_in(
                None,
                SignInKind::Yggdrasil(YggdrasilAuthorizer::offline(username)),
                false,
            )
    }

    pub fn edit_offline(&self, account_id: AccountId, username: String) -> bool {
        let username = username.trim().to_owned();
        !username.is_empty()
            && self.spawn_sign_in(
                Some(account_id),
                SignInKind::Offline(OfflineAuthorizer { username }),
                false,
            )
    }

    pub fn edit_local_yggdrasil(&self, account_id: AccountId, username: String) -> bool {
        let username = username.trim().to_owned();
        !username.is_empty()
            && self.spawn_sign_in(
                Some(account_id),
                SignInKind::Yggdrasil(YggdrasilAuthorizer::offline(username)),
                false,
            )
    }

    pub fn edit_yggdrasil(
        &self,
        account_id: AccountId,
        base_url: String,
        username: String,
        password: String,
    ) -> bool {
        let Some(authorizer) =
            yggdrasil_authorizer(base_url, username, password, self.http_client.clone())
        else {
            return false;
        };
        self.spawn_sign_in(Some(account_id), SignInKind::Yggdrasil(authorizer), true)
    }

    fn spawn_sign_in(&self, old_id: Option<AccountId>, kind: SignInKind, backup: bool) -> bool {
        if !self.try_claim_auth() {
            return false;
        }
        let store = self.store.clone();
        let skin_store = self.skin_store.clone();
        let cape_store = self.cape_store.clone();
        let skins = self.skins.clone();
        let capes = self.capes.clone();
        let http_client = self.http_client.clone();
        let state = self.state.clone();
        let write_lock = self.write_lock.clone();
        let active_auth = self.active_auth.clone();
        let auth_error = self.auth_error.clone();
        let redraw = self.redraw.clone();
        let notifier = self.notifier.clone();
        self.redraw.trigger();

        let handle = tokio::spawn(async move {
            let result: anyhow::Result<()> = async {
                let account: Box<dyn Account> = match kind {
                    SignInKind::Offline(authorizer) => Box::new(store.sign_in(&authorizer).await?),
                    SignInKind::Yggdrasil(authorizer) => {
                        Box::new(store.sign_in(&authorizer).await?)
                    }
                };
                let _guard = write_lock.lock().await;
                finish_sign_in(
                    &store,
                    &skin_store,
                    &cape_store,
                    &skins,
                    &capes,
                    &http_client,
                    old_id,
                    account.as_ref(),
                    backup,
                )
                .await
            }
            .await;

            *lock_mutex(&active_auth) = None;
            match result {
                Ok(()) => Self::reload_cached_latest(&state, store),
                Err(error) => {
                    let message = format!("{error:#}");
                    *lock_mutex(&auth_error) = Some(message.clone());
                    notifier.error(message);
                }
            }
            redraw.trigger();
        });
        self.set_auth_abort(handle.abort_handle());
        true
    }

    pub fn cancel_authorization(&self) {
        if let Some(active) = lock_mutex(&self.active_auth).take()
            && let Some(abort) = active.abort
        {
            abort.abort();
        }
        *lock_mutex(&self.authorization) = AuthorizationState::Idle;
        *lock_mutex(&self.auth_error) = None;
        self.redraw.trigger();
    }

    pub fn select(&self, account_id: AccountId) {
        let store = self.store.clone();
        let state = self.state.clone();
        let write_lock = self.write_lock.clone();
        let notifier = self.notifier.clone();
        tokio::spawn(async move {
            let _guard = write_lock.lock().await;
            match store.select(account_id).await {
                Ok(()) => Self::reload_cached_latest(&state, store),
                Err(error) => notifier.error(format!("{error:#}")),
            }
        });
    }

    pub fn remove(&self, account_id: AccountId) {
        let store = self.store.clone();
        let skin_store = self.skin_store.clone();
        let cape_store = self.cape_store.clone();
        let skins = self.skins.clone();
        let state = self.state.clone();
        let write_lock = self.write_lock.clone();
        let notifier = self.notifier.clone();
        tokio::spawn(async move {
            let _guard = write_lock.lock().await;
            match store.remove(account_id).await {
                Ok(()) => {
                    let _ = skin_store.clear_selection(account_id).await;
                    let _ = cape_store.clear_selection(account_id).await;
                    skins.evict_preview(account_id);
                    Self::reload_cached_latest(&state, store);
                }
                Err(error) => notifier.error(format!("{error:#}")),
            }
        });
    }
}

enum SignInKind {
    Offline(OfflineAuthorizer),
    Yggdrasil(YggdrasilAuthorizer),
}

#[allow(clippy::too_many_arguments)]
async fn finish_sign_in(
    store: &Arc<AccountStore>,
    skin_store: &Arc<SkinStore>,
    cape_store: &Arc<CapeStore>,
    skins: &Arc<SkinService>,
    capes: &Arc<CapeService>,
    http_client: &SwappableClient,
    old_id: Option<AccountId>,
    account: &dyn Account,
    backup: bool,
) -> Result<(), Error> {
    let new_id = account.account_id();
    if let Some(old_id) = old_id
        && old_id != new_id
    {
        if let Ok(Some(selected_skin)) = skin_store.selected(old_id).await {
            let _ = skin_store
                .select(new_id, selected_skin.asset.id, selected_skin.model)
                .await;
            let _ = skin_store.clear_selection(old_id).await;
        }
        if let Ok(Some(selected_cape)) = cape_store.selected(old_id).await {
            let _ = cape_store.select(new_id, selected_cape.asset.id).await;
            let _ = cape_store.clear_selection(old_id).await;
        }
        skins.evict_preview(old_id);
        store.remove(old_id).await?;
    }
    skins.evict_preview(new_id);
    store.select(new_id).await?;
    if backup {
        spawn_background_texture_backup(
            store.clone(),
            skin_store.clone(),
            cape_store.clone(),
            skins.clone(),
            capes.clone(),
            http_client.clone(),
            new_id,
            account.display_name().to_owned(),
            account.authorizer_id().to_owned(),
            account.credential().kind,
            account.credential().auth_server,
        );
    }
    Ok(())
}

fn yggdrasil_authorizer(
    base_url: String,
    username: String,
    password: String,
    http_client: SwappableClient,
) -> Option<YggdrasilAuthorizer> {
    let base_url = base_url.trim().trim_end_matches('/').to_owned();
    let username = username.trim().to_owned();
    if base_url.is_empty() || username.is_empty() || password.is_empty() {
        return None;
    }
    Some(YggdrasilAuthorizer::new(base_url, username, password).with_http_client(http_client))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SiteMetadataPolicy {
    Cached,
    Refresh,
}

async fn load_account_state(
    store: &AccountStore,
    policy: SiteMetadataPolicy,
) -> Result<AccountState, Error> {
    let index = store.index().await;
    let mut accounts = Vec::new();
    for account in store.list().await? {
        let credential = account.credential();
        let local = account.authorizer_id() == YGGDRASIL_AUTHORIZER_ID
            && credential.kind == CredentialKind::Legacy;
        let server_name = if account.authorizer_id() == YGGDRASIL_AUTHORIZER_ID && !local {
            resolve_yggdrasil_server_name(
                store,
                account.account_id(),
                credential.auth_server.as_deref(),
                policy,
            )
            .await
        } else {
            None
        };
        accounts.push(AccountSummary {
            id: account.account_id(),
            name: account.display_name().to_owned(),
            local,
            needs_refresh: account.needs_refresh(),
            authorizer: account.authorizer_id().to_owned(),
            auth_server: credential.auth_server,
            server_name,
        });
    }
    accounts.sort_by(|left, right| left.name.cmp(&right.name));

    Ok(AccountState {
        accounts,
        selected: index.selected.map(|reference| reference.account_id),
    })
}

#[allow(clippy::too_many_arguments)]
fn spawn_background_texture_backup(
    store: Arc<AccountStore>,
    skin_store: Arc<SkinStore>,
    cape_store: Arc<CapeStore>,
    skins: Arc<SkinService>,
    _capes: Arc<CapeService>,
    http_client: SwappableClient,
    account_id: AccountId,
    display_name: String,
    authorizer_id: String,
    credential_kind: CredentialKind,
    auth_server: Option<String>,
) {
    if credential_kind == CredentialKind::Legacy {
        return;
    }
    tokio::spawn(async move {
        let source = if authorizer_id == YGGDRASIL_AUTHORIZER_ID {
            resolve_yggdrasil_server_name(
                &store,
                account_id,
                auth_server.as_deref(),
                SiteMetadataPolicy::Cached,
            )
            .await
            .unwrap_or_else(|| authorizer_slug(&authorizer_id).to_owned())
        } else {
            authorizer_slug(&authorizer_id).to_owned()
        };
        let base_name = format!("{display_name}-{source}");
        let Ok(textures) = store.textures(account_id).await else {
            return;
        };
        if let Some(ref skin) = textures.skin
            && let Ok(bytes) = fetch_texture(&http_client, &skin.url).await
            && let Ok(asset) = skin_store
                .import(base_name.clone(), bytes, skin.model)
                .await
        {
            let _ = skin_store.select(account_id, asset.id, skin.model).await;
            skins.evict_preview(account_id);
        }
        if authorizer_id == YGGDRASIL_AUTHORIZER_ID
            && let Some(cape) = textures.active_cape().cloned()
            && let Ok(bytes) = fetch_texture(&http_client, &cape.url).await
        {
            let cape_name = cape
                .alias
                .filter(|alias| !alias.trim().is_empty())
                .map(|alias| format!("{base_name}-{alias}"))
                .unwrap_or(base_name);
            if let Ok(asset) = cape_store.import(cape_name, bytes).await {
                let _ = cape_store.select(account_id, asset.id).await;
            }
        }
    });
}

async fn resolve_yggdrasil_server_name(
    store: &AccountStore,
    account_id: AccountId,
    auth_server: Option<&str>,
    policy: SiteMetadataPolicy,
) -> Option<String> {
    let metadata = match policy {
        SiteMetadataPolicy::Refresh => match auth_server.and_then(YggdrasilSiteId::new) {
            Some(site) => store.refresh_site_metadata(&site).await.ok().flatten(),
            None => store.account_site_metadata(account_id).await.ok().flatten(),
        },
        SiteMetadataPolicy::Cached => store.account_site_metadata(account_id).await.ok().flatten(),
    };
    metadata.as_ref().and_then(server_name_from_metadata)
}

fn server_name_from_metadata(metadata: &YggdrasilSiteMetadata) -> Option<String> {
    metadata
        .meta
        .meta
        .server_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

fn authorizer_label(authorizer: &str, local: bool, server_name: Option<&str>) -> String {
    match (authorizer_slug(authorizer), local) {
        ("microsoft", _) => t!("accounts.microsoft").into_owned(),
        ("yggdrasil", true) => t!("accounts.local_yggdrasil").into_owned(),
        ("yggdrasil", false) => server_name
            .map(str::to_owned)
            .unwrap_or_else(|| t!("accounts.yggdrasil").into_owned()),
        ("offline", _) => t!("accounts.offline").into_owned(),
        (other, _) => other.to_owned(),
    }
}

fn authorizer_slug(authorizer: &str) -> &str {
    match authorizer {
        MICROSOFT_AUTHORIZER_ID => "microsoft",
        YGGDRASIL_AUTHORIZER_ID => "yggdrasil",
        OFFLINE_AUTHORIZER_ID => "offline",
        other => other,
    }
}
