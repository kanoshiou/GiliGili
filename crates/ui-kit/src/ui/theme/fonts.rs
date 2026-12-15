use std::borrow::Cow;

use app_core::backup::{CustomFont, FontChange, FontFile, LocalData};
use gpui_kit::{FontWeight, Global, TextSystem, component::Theme, font};
use ui_core::preferences::Settings;

pub struct InterfaceFonts {
    default: String,
    installed: Vec<String>,
    loaded: Option<u64>,
    stored: Option<FontFile>,
}

impl Global for InterfaceFonts {}

pub struct PreparedInterfaceFonts {
    custom_family: Option<String>,
    installed: Vec<String>,
    stored: Option<FontFile>,
    result: Result<(), String>,
}

impl InterfaceFonts {
    pub fn prepare(local: &dyn LocalData<Settings>, text: &TextSystem) -> PreparedInterfaceFonts {
        let mut stored = None;
        let mut custom_family = None;
        let result = local.load_font().and_then(|font| {
            if let Some(CustomFont { file, bytes, family }) = font {
                stored = Some(file);
                text.add_fonts(vec![Cow::Owned(bytes)])
                    .map_err(|_| "无法加载自定义字体。".to_owned())?;
                custom_family = Some(family);
            }
            Ok(())
        });
        let installed = text.all_font_names();
        PreparedInterfaceFonts { custom_family, installed, stored, result }
    }

    pub fn install(
        PreparedInterfaceFonts { custom_family, installed, stored, result }: PreparedInterfaceFonts,
        cx: &mut gpui_kit::App,
    ) -> Result<(), String> {
        let default = custom_family.unwrap_or_else(|| {
            [
                "Noto Sans CJK SC",
                "Microsoft YaHei UI",
                "PingFang SC",
                "Noto Sans SC",
                "WenQuanYi Micro Hei",
            ]
            .into_iter()
            .find(|family| has_family(&installed, family))
            .map(str::to_owned)
            .unwrap_or_else(|| Theme::global(cx).font_family.to_string())
        });
        cx.set_global(Self {
            default,
            installed,
            loaded: stored.as_ref().map(|file| file.content_id),
            stored,
        });
        result
    }

    pub fn prewarm(&self, settings: &Settings, cx: &gpui_kit::App) {
        let family = font(self.resolve(settings).to_owned());
        let text = cx.text_system().clone();
        cx.background_executor()
            .spawn(async move {
                text.prewarm_fonts(&[FontWeight::NORMAL, FontWeight::MEDIUM, FontWeight::SEMIBOLD].map(
                    |weight| {
                        let mut face = family.clone();
                        face.weight = weight;
                        face
                    },
                ));
            })
            .detach();
    }

    pub fn default_family(&self) -> &str {
        &self.default
    }

    pub fn installed_families(&self) -> &[String] {
        &self.installed
    }

    pub fn stored_font(&self) -> Option<&FontFile> {
        self.stored.as_ref()
    }

    pub fn apply_change(change: FontChange, cx: &mut gpui_kit::App) {
        cx.global_mut::<Self>().stored = match change {
            FontChange::Installed(file) => Some(file),
            FontChange::Removed => None,
        };
    }

    pub fn restart_needed(&self) -> bool {
        self.loaded != self.stored.as_ref().map(|file| file.content_id)
    }

    pub fn selected<'a>(&'a self, settings: &'a Settings) -> Option<&'a str> {
        settings
            .font_family
            .as_deref()
            .filter(|name| has_family(&self.installed, name))
    }

    pub fn resolve<'a>(&'a self, settings: &'a Settings) -> &'a str {
        self.selected(settings).unwrap_or(&self.default)
    }
}

fn has_family(installed: &[String], name: &str) -> bool {
    installed.binary_search_by(|family| family.as_str().cmp(name)).is_ok()
}
