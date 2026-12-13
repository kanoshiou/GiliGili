use app_core::space::account::{PrivacyKey, PrivacySetting};
use gpui_kit::{
    Context, Div, Window,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
    },
    prelude::*,
};
use ui_kit::ui::settings::{SettingRow, action_flow, hint, row_inset, section, settings_switch};

pub const TITLE: &str = "个人空间隐私";

pub struct PrivacyForm {
    saved: Vec<PrivacySetting>,
    draft: Vec<PrivacySetting>,
}

impl PrivacyForm {
    pub fn new(saved: Vec<PrivacySetting>) -> Self {
        Self { draft: saved.clone(), saved }
    }

    pub fn summary(&self) -> String {
        if self.saved.is_empty() {
            return "暂无可编辑项".into();
        }
        let public = self.saved.iter().filter(|setting| setting.enabled).count();
        match public {
            0 => "全部仅自己可见".into(),
            count => format!("已公开 {count} 项"),
        }
    }

    pub fn changes(&self) -> Vec<PrivacySetting> {
        self.draft
            .iter()
            .zip(&self.saved)
            .filter_map(|(current, saved)| (current != saved).then_some(*current))
            .collect()
    }

    pub fn commit(&mut self) {
        self.saved.clone_from(&self.draft);
    }

    pub fn set(&mut self, key: PrivacyKey, value: bool) {
        if let Some(setting) = self.draft.iter_mut().find(|setting| setting.key == key) {
            setting.enabled = value;
        }
    }

    pub fn render<V: 'static>(
        &self,
        saving: bool,
        change: fn(&mut V, PrivacyKey, bool),
        save: fn(&mut V, &Window, &mut Context<V>),
        cx: &Context<V>,
    ) -> Div {
        if self.draft.is_empty() {
            return section(
                TITLE,
                None,
                [row_inset().child(hint("当前账号没有可编辑的空间隐私设置", cx))],
                cx,
            );
        }
        let rows = self.draft.iter().map(|setting| {
            let key = setting.key;
            let label = key.label();
            let control = settings_switch(label, label, setting.enabled, cx)
                .disabled(saving)
                .on_change(cx.listener(move |view, &value, _, cx| {
                    change(view, key, value);
                    cx.notify();
                }));
            SettingRow::new(label, control).render(cx)
        });
        let changed = self.saved != self.draft;
        let button = Button::new("space-save-privacy")
            .primary()
            .small()
            .label(if saving {
                "保存中…"
            } else {
                "保存空间隐私"
            })
            .disabled(saving || !changed)
            .on_click(cx.listener(move |view, _, window, cx| save(view, window, cx)));
        let actions = action_flow()
            .child(hint("保存后同步至 B 站个人空间", cx))
            .when(changed || saving, |row| row.child(button));
        section(TITLE, Some(actions.into_any_element()), rows, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_privacy_response_is_distinct_from_all_private() {
        assert_eq!(PrivacyForm::new(vec![]).summary(), "暂无可编辑项");
        let form = PrivacyForm::new(vec![PrivacySetting { key: PrivacyKey::Fans, enabled: false }]);
        assert_eq!(form.summary(), "全部仅自己可见");
    }

    #[test]
    fn saving_only_updates_changed_space_preferences() {
        let mut form = PrivacyForm::new(vec![
            PrivacySetting { key: PrivacyKey::Favorites, enabled: true },
            PrivacySetting { key: PrivacyKey::Fans, enabled: false },
        ]);
        form.set(PrivacyKey::Fans, true);
        form.set(PrivacyKey::Games, true);
        assert!(form.changes() == [PrivacySetting { key: PrivacyKey::Fans, enabled: true }]);
        assert_eq!(form.summary(), "已公开 1 项");
        form.commit();
        assert_eq!(form.summary(), "已公开 2 项");
        assert!(form.changes().is_empty());
    }
}
