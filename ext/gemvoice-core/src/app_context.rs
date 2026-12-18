//! App categories select local formatting rules. No app identifier is sent.
use serde::{Deserialize, Serialize};

pub const MAX_RULES: usize = 50;
pub const MAX_APP_ID_CHARS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppCategory {
    Email,
    Chat,
    Code,
    Docs,
}

impl AppCategory {
    fn key(self) -> &'static str {
        match self {
            Self::Email => "category:email",
            Self::Chat => "category:chat",
            Self::Code => "category:code",
            Self::Docs => "category:docs",
        }
    }

    pub fn classify(id: &str) -> Option<Self> {
        let lower = id.to_lowercase();
        let name = lower.as_str();
        Some(match name {
            "com.apple.mail"
            | "com.microsoft.outlook"
            | "org.mozilla.thunderbird"
            | "com.readdle.smartemail-mac"
            | "outlook.exe"
            | "olk.exe"
            | "thunderbird.exe"
            | "hxoutlook.exe" => Self::Email,
            "com.apple.ichat"
            | "com.apple.messages"
            | "com.tinyspeck.slackmacgap"
            | "com.hnc.discord"
            | "com.microsoft.teams"
            | "com.microsoft.teams2"
            | "ru.keepcoder.telegram"
            | "org.telegram.desktop"
            | "net.whatsapp.whatsapp"
            | "org.whispersystems.signal-desktop"
            | "slack.exe"
            | "discord.exe"
            | "telegram.exe"
            | "signal.exe"
            | "whatsapp.exe"
            | "teams.exe"
            | "ms-teams.exe"
            | "com.vng.zalo"
            | "io.github.toanbku.fmess"
            | "com.facebook.archon"
            | "com.facebook.archon.developerid"
            | "zalo.exe" => Self::Chat,
            "com.microsoft.vscode"
            | "com.microsoft.vscodeinsiders"
            | "com.apple.dt.xcode"
            | "com.apple.terminal"
            | "com.google.android.studio"
            | "com.googlecode.iterm2"
            | "com.todesktop.230313mzl4w4u92"
            | "dev.zed.zed"
            | "com.sublimetext.4"
            | "com.stablyai.orca"
            | "com.mitchellh.ghostty"
            | "dev.warp.warp-stable"
            | "code.exe"
            | "code - insiders.exe"
            | "cursor.exe"
            | "devenv.exe"
            | "windowsterminal.exe"
            | "sublime_text.exe"
            | "notepad++.exe"
            | "zed.exe" => Self::Code,
            "com.apple.iwork.pages"
            | "com.apple.textedit"
            | "com.apple.notes"
            | "com.microsoft.word"
            | "notion.id"
            | "md.obsidian"
            | "net.shinyfrog.bear"
            | "winword.exe"
            | "notepad.exe"
            | "notion.exe"
            | "obsidian.exe"
            | "onenote.exe"
            | "soffice.bin" => Self::Docs,
            _ if name.starts_with("com.jetbrains.") || jetbrains_exe(name) => Self::Code,
            _ => return None,
        })
    }
}

fn jetbrains_exe(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".exe") else { return false };
    matches!(
        stem.strip_suffix("64").unwrap_or(stem),
        "idea"
            | "pycharm"
            | "goland"
            | "rider"
            | "webstorm"
            | "phpstorm"
            | "clion"
            | "datagrip"
            | "rubymine"
            | "rustrover"
            | "studio"
            | "dataspell"
            | "fleet"
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub target: String,
    pub enabled: bool,
}

pub fn valid_target(input: &str) -> Option<String> {
    let key = input.trim().to_lowercase();
    if key.starts_with("category:") {
        return matches!(key.as_str(), "category:email" | "category:chat" | "category:code" | "category:docs")
            .then_some(key);
    }
    (key.chars().count() <= MAX_APP_ID_CHARS
        && key.split('.').count() >= 2
        && key.split('.').all(|s| !s.trim().is_empty())
        && !key.chars().any(|c| c.is_control() || "/\\:*?\"<>|".contains(c)))
    .then_some(key)
}

// A malformed rule must not reset unrelated settings, including privacy opt-outs.
pub(crate) fn read_rules<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Rule>, D::Error> {
    let raw = serde_json::Value::deserialize(d)?;
    let rules = match raw {
        serde_json::Value::Array(values) => values.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect(),
        _ => Vec::new(),
    };
    Ok(sanitize(rules))
}

pub fn sanitize(rules: Vec<Rule>) -> Vec<Rule> {
    let mut seen = std::collections::HashSet::new();
    rules
        .into_iter()
        .filter_map(|r| {
            let target = valid_target(&r.target)?;
            seen.insert(target.clone()).then_some(Rule { target, enabled: r.enabled })
        })
        .take(MAX_RULES)
        .collect()
}

pub fn resolve(id: Option<&str>, rules: &[Rule], global: bool) -> (bool, Option<AppCategory>) {
    let Some(id) = id else { return (global, None) };
    let category = AppCategory::classify(id);
    let find = |key: &str| rules.iter().find(|r| r.target == key).map(|r| r.enabled);
    let enabled = find(&id.to_lowercase()).or_else(|| category.and_then(|c| find(c.key()))).unwrap_or(global);
    (enabled, category.filter(|_| enabled))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rule(target: &str, enabled: bool) -> Rule {
        Rule { target: target.into(), enabled }
    }

    #[test]
    fn exact_then_category_then_global() {
        let rules = sanitize(vec![rule("category:CODE", true), rule(" CODE.exe ", false), rule("code.exe", true)]);
        assert_eq!(rules.len(), 2);
        assert_eq!(resolve(Some("Code.EXE"), &rules, true), (false, None));
        for id in ["com.jetbrains.PyCharm", "IDEA64.EXE", "com.apple.dt.Xcode"] {
            assert_eq!(resolve(Some(id), &rules, false), (true, Some(AppCategory::Code)));
        }
        for id in ["chrome.exe", "msedge.exe", "com.apple.Safari", "org.mozilla.firefox", "idea64fake.exe"] {
            assert_eq!(resolve(Some(id), &rules, true), (true, None));
        }
        assert_eq!(resolve(Some("outlook.exe"), &[], true).1, Some(AppCategory::Email));
        assert_eq!(resolve(Some("SLACK.exe"), &[], true).1, Some(AppCategory::Chat));
        assert_eq!(resolve(Some("com.apple.Notes"), &[], true).1, Some(AppCategory::Docs));
    }

    #[test]
    fn categorizes_common_desktop_apps() {
        for (category, ids) in [
            (
                AppCategory::Chat,
                &["com.vng.zalo", "io.github.toanbku.fmess", "com.facebook.archon", "com.facebook.archon.developerid"]
                    [..],
            ),
            (AppCategory::Code, &["com.stablyai.orca", "com.mitchellh.ghostty", "dev.warp.warp-stable"]),
            (AppCategory::Docs, &["net.shinyfrog.bear"]),
        ] {
            for id in ids {
                assert_eq!(AppCategory::classify(id), Some(category));
            }
        }
    }

    #[test]
    fn malformed_rule_does_not_reenable_context() {
        let settings: crate::settings::Settings = serde_json::from_value(serde_json::json!({
            "field_context_enabled":false,"auto_learn_vocabulary":false,
            "smart_rules":[null,{"target":"bad"},{"target":"Mail.EXE","enabled":false}]
        }))
        .unwrap();
        assert!(!settings.field_context_enabled && !settings.auto_learn_vocabulary);
        assert_eq!(settings.smart_rules, vec![rule("mail.exe", false)]);
    }
    #[test]
    fn bounds_after_validation() {
        let mut rules = vec![rule("category:bad", false), rule("/tmp/mail.exe", false), rule(&"x.".repeat(70), true)];
        rules.extend((0..70).map(|i| rule(&format!("app{i}.exe"), true)));
        let clean = sanitize(rules);
        assert_eq!(clean.len(), MAX_RULES);
        assert_eq!(clean[0].target, "app0.exe");
        assert_eq!(sanitize(clean.clone()), clean);
    }
}
