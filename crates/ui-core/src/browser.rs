use gpui_kit::App;
use url::Url;

pub fn open(value: &str, cx: &App) {
    let Ok(address) = Url::parse(value) else {
        return;
    };
    if can_open(&address) {
        cx.open_url(address.as_str());
    }
}

pub(crate) fn can_open(address: &Url) -> bool {
    matches!(address.scheme(), "http" | "https")
        && address.has_host()
        && address.username().is_empty()
        && address.password().is_none()
}
