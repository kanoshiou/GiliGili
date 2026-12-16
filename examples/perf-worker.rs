use app_core::accounts::{
    AccountScope, AccountSelection, Accounts, Identity, LoginRequest, Purpose, Session, Buvid,
    auth::Authentication,
};
use storage::{accounts::AccountStore, backup, cache::Cache, offline};

struct PlaybackProfile {
    session: Session,
    buvid: Option<Buvid>,
}

impl PlaybackProfile {
    fn load(remote: &impl Authentication) -> Result<Self, String> {
        let path = std::env::var_os("GILIGILI_PERF_ACCOUNTS").ok_or("缺少播放账号路径")?;
        let store =
            AccountStore::open_read_only(std::path::PathBuf::from(path).join(AccountStore::FILENAME))
                .map_err(|error| error.to_string())?;
        let selection = AccountSelection::read(&store, Purpose::Playback, AccountScope::SavedOnly)?;
        let session = selection.session.ok_or("请先在 GiliGili 选择已登录的播放账号")?;
        let verified = remote
            .recheck_session(&session, selection.buvid.as_ref())
            .map_err(|_| "播放账号登录校验失败")?;
        if verified.account().mid != session.account().mid {
            return Err("播放账号不匹配".into());
        }
        Ok(Self { session: verified, buvid: selection.buvid })
    }
}

impl app_core::Repositories for PlaybackProfile {
    fn accounts(&self) -> Result<Box<dyn Accounts>, String> {
        let store = AccountStore::in_memory().map_err(|error| error.to_string())?;
        store.login(LoginRequest::Add, &self.session)?;
        store
            .set_buvid(Identity::Saved(self.session.account().mid), self.buvid.as_ref())
            .map_err(|error| error.to_string())?;
        store
            .switch(Purpose::History, Identity::Guest)
            .map_err(|error| error.to_string())?;
        store
            .switch(Purpose::Recommendations, Identity::Guest)
            .map_err(|error| error.to_string())?;
        Ok(Box::new(store))
    }

    fn history(&self) -> Result<Box<dyn app_core::history::History>, String> {
        app_core::Repositories::history(&storage::Repositories)
    }
}

fn main() {
    assert!(std::env::var_os("GILIGILI_PERF_WORKER").is_some());
    if let Ok(url) = std::env::var("GILIGILI_PERF_DANMAKU") {
        let Some(link) = app_core::links::VideoLink::parse(&url) else {
            std::process::exit(2);
        };
        let Some((start, end)) = std::env::var("GILIGILI_PERF_INTERVAL")
            .ok()
            .and_then(|value| {
                let (start, end) = value.split_once('-')?;
                Some((start.parse::<u32>().ok()?, end.parse::<u32>().ok()?))
            })
            .filter(|(start, end)| start < end)
        else {
            std::process::exit(2);
        };
        return app_ui::soak::run_danmaku(
            backup::LocalFiles,
            media_mpv::MpvBackend::default(),
            |prefs| {
                let cache = Cache::open_or_memory(prefs.cache_max_bytes);
                let remote = adapter::connect(prefs, cache)?;
                let profile =
                    PlaybackProfile::load(&remote).inspect_err(|_| println!("account-error"))?;
                println!("account-verified");
                Ok(
                    app_core::Application::new(remote, profile, backup::WebDav, offline::LocalFiles)
                        .with_snapshots(storage::snapshots::PageSnapshots::open_or_memory()),
                )
            },
            link,
            f64::from(start)..f64::from(end),
        );
    }
    app_ui::soak::run_perf(
        backup::LocalFiles,
        media_mpv::MpvBackend::default(),
        |prefs| {
            let cache = Cache::open_or_memory(prefs.cache_max_bytes);
            Ok(app_core::Application::new(
                adapter::memory_soak(prefs, cache)?,
                storage::Repositories,
                backup::WebDav,
                offline::LocalFiles,
            )
            .with_snapshots(storage::snapshots::PageSnapshots::open_or_memory()))
        },
        std::env::var("GILIGILI_PERF_VIDEO").ok(),
    );
}
