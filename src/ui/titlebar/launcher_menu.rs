//! Local shell and grouped SSH profile launcher dropdown menu.

use std::collections::BTreeMap;

use cpui::{IconName, Shortcut, Ui};

use crate::i18n::t;
use crate::profile::SshProfile;
use crate::session::ShellProfile;
use crate::ui::titlebar::TitlebarAction;

const MAX_INLINE_SSH_PROFILES: usize = 5;
const MAX_MENU_PROFILES_PER_LIST: usize = 12;
const MAX_MENU_LABEL_CHARS: usize = 42;

#[derive(Debug, PartialEq, Eq)]
enum SshMenuLayout<'a> {
    Empty,
    Inline(Vec<&'a SshProfile>),
    /// Single top-level `SSH Profiles (N) ▸` submenu (when `> 5` profiles and none have a group).
    SingleSubmenu(Vec<&'a SshProfile>),
    /// Top-level per-group submenus (`<Group> (N) ▸`, plus optional `No Group (N) ▸`), max 2 levels.
    GroupedSubmenus(Vec<(SshGroupBucket, Vec<&'a SshProfile>)>),
}

/// Organize SSH profiles for the New Tab dropdown (always at most 2 levels):
/// - `<= MAX_INLINE_SSH_PROFILES` (5): inline all profiles at level 1 regardless of group.
/// - `> MAX_INLINE_SSH_PROFILES` without groups: single `SSH Profiles (N) ▸` submenu.
/// - `> MAX_INLINE_SSH_PROFILES` with groups: lift each group directly to level 1 as a submenu,
///   putting any ungrouped entries under `No Group (N) ▸`.
fn organize_ssh_menu_groups(profiles: &[SshProfile]) -> SshMenuLayout<'_> {
    if profiles.is_empty() {
        return SshMenuLayout::Empty;
    }

    if profiles.len() <= MAX_INLINE_SSH_PROFILES {
        return SshMenuLayout::Inline(profiles.iter().collect());
    }

    let mut grouped: BTreeMap<String, (String, Vec<&SshProfile>)> = BTreeMap::new();
    let mut ungrouped = Vec::new();
    for profile in profiles {
        if let Some(group) = profile
            .group
            .as_deref()
            .map(str::trim)
            .filter(|g| !g.is_empty())
        {
            let key = group.to_ascii_lowercase();
            grouped
                .entry(key)
                .or_insert_with(|| (group.to_string(), Vec::new()))
                .1
                .push(profile);
        } else {
            ungrouped.push(profile);
        }
    }

    if grouped.is_empty() {
        return SshMenuLayout::SingleSubmenu(ungrouped);
    }

    let mut buckets: Vec<(SshGroupBucket, Vec<&SshProfile>)> = grouped
        .into_values()
        .map(|(name, items)| (SshGroupBucket::Named(name), items))
        .collect();
    if !ungrouped.is_empty() {
        buckets.push((SshGroupBucket::NoGroup, ungrouped));
    }
    SshMenuLayout::GroupedSubmenus(buckets)
}

/// Display name of a bucket in the grouped SSH profile submenu layout.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SshGroupBucket {
    /// User-defined profile group name.
    Named(String),
    /// Fallback bucket for profiles without a group (`"No Group"`).
    NoGroup,
}

impl SshGroupBucket {
    fn display_name(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::Named(name) => std::borrow::Cow::Borrowed(name.as_str()),
            Self::NoGroup => t!("titlebar.launcher.no_group"),
        }
    }
}

fn format_ssh_menu_label(profile: &SshProfile) -> String {
    let full = format!("{} ({}@{})", profile.name, profile.username, profile.host);
    if full.chars().count() <= MAX_MENU_LABEL_CHARS {
        return full;
    }
    let truncated: String = full
        .chars()
        .take(MAX_MENU_LABEL_CHARS.saturating_sub(1))
        .collect();
    format!("{truncated}…")
}

fn render_ssh_profile_menu_items(
    ui: &mut Ui<'_>,
    profiles: &[&SshProfile],
    actions: &mut Vec<TitlebarAction>,
) {
    for profile in profiles.iter().take(MAX_MENU_PROFILES_PER_LIST) {
        let label = format_ssh_menu_label(profile);
        if ui.menu_item(&label).icon(IconName::Lock).clicked() {
            actions.push(TitlebarAction::ConnectSshProfile((*profile).clone()));
        }
    }
    let overflow = profiles.len().saturating_sub(MAX_MENU_PROFILES_PER_LIST);
    if overflow > 0 {
        ui.menu_separator();
        if ui
            .menu_item(t!("titlebar.launcher.more_profiles", count = overflow))
            .icon(IconName::Settings)
            .clicked()
        {
            actions.push(TitlebarAction::OpenProfilesManager);
        }
    }
}

/// Render the New Tab launcher dropdown containing local shells and grouped SSH profiles.
pub(crate) fn render_launcher_dropdown(
    ui: &mut Ui<'_>,
    available_shells: &[ShellProfile],
    default_shell: &ShellProfile,
    ssh_profiles: &[SshProfile],
    actions: &mut Vec<TitlebarAction>,
) {
    ui.menu_label(t!("titlebar.launcher.local_shells"));
    for shell in available_shells {
        let is_default = shell.id == default_shell.id;
        let label = if is_default {
            t!(
                "titlebar.launcher.shell_default",
                name = shell.name.as_str()
            )
            .into_owned()
        } else {
            shell.name.clone()
        };
        if ui.menu_item(&label).icon(IconName::Terminal).clicked() {
            actions.push(TitlebarAction::NewShellTab(shell.clone()));
        }
    }

    match organize_ssh_menu_groups(ssh_profiles) {
        SshMenuLayout::Empty => {}
        SshMenuLayout::Inline(items) => {
            ui.menu_separator();
            ui.menu_label(t!("titlebar.launcher.ssh_profiles"));
            render_ssh_profile_menu_items(ui, &items, actions);
        }
        SshMenuLayout::SingleSubmenu(items) => {
            ui.menu_separator();
            ui.submenu(t!(
                "titlebar.launcher.ssh_profiles_count",
                count = items.len()
            ))
            .icon(IconName::Lock)
            .children(|ui| {
                render_ssh_profile_menu_items(ui, &items, actions);
            });
        }
        SshMenuLayout::GroupedSubmenus(buckets) => {
            ui.menu_separator();
            ui.menu_label(t!("titlebar.launcher.ssh_profiles"));
            for (group_name, members) in &buckets {
                ui.submenu(t!(
                    "titlebar.launcher.group_count",
                    name = group_name.display_name().as_ref(),
                    count = members.len()
                ))
                .icon(IconName::Folder)
                .children(|ui| {
                    render_ssh_profile_menu_items(ui, members, actions);
                });
            }
        }
    }

    ui.menu_separator();
    if ui
        .menu_item(t!("titlebar.launcher.manage_ssh_profiles"))
        .icon(IconName::Settings)
        .shortcut(Shortcut::new('p').ctrl().shift())
        .clicked()
    {
        actions.push(TitlebarAction::OpenProfilesManager);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_profile(name: &str, group: Option<&str>, host: &str) -> SshProfile {
        SshProfile {
            id: format!("id-{name}"),
            name: name.to_string(),
            group: group.map(ToString::to_string),
            host: host.to_string(),
            port: 22,
            username: "root".to_string(),
            auth: crate::profile::SshAuthMethod::Password,
            keepalive_secs: 30,
        }
    }

    #[test]
    fn ssh_menu_layout_inlines_up_to_five_and_keeps_max_two_levels() {
        assert_eq!(organize_ssh_menu_groups(&[]), SshMenuLayout::Empty);

        // <= 5 profiles stay inline even when they have groups (e.g. imported "SSH Config").
        let small_grouped = vec![
            make_profile("web-1", Some("SSH Config"), "10.0.1.1"),
            make_profile("db-1", Some("Prod"), "10.0.2.1"),
            make_profile("bastion", None, "10.0.0.1"),
        ];
        assert!(matches!(
            organize_ssh_menu_groups(&small_grouped),
            SshMenuLayout::Inline(items) if items.len() == 3
        ));

        // > 5 ungrouped profiles fold into a single top-level submenu.
        let large_ungrouped: Vec<SshProfile> = (1..=6)
            .map(|i| make_profile(&format!("srv-{i}"), None, "10.0.0.1"))
            .collect();
        assert!(matches!(
            organize_ssh_menu_groups(&large_ungrouped),
            SshMenuLayout::SingleSubmenu(items) if items.len() == 6
        ));

        // > 5 grouped profiles lift each group directly to level 1, with ungrouped under "No Group".
        let large_grouped = vec![
            make_profile("web-1", Some("Prod"), "10.0.1.1"),
            make_profile("web-2", Some("Prod"), "10.0.1.2"),
            make_profile("db-1", Some("dev"), "10.0.2.1"),
            make_profile("cache-1", Some("dev"), "10.0.2.2"),
            make_profile("bastion", None, "10.0.0.1"),
            make_profile("jump", None, "10.0.0.2"),
        ];
        match organize_ssh_menu_groups(&large_grouped) {
            SshMenuLayout::GroupedSubmenus(buckets) => {
                assert_eq!(buckets.len(), 3);
                assert_eq!(buckets[0].0, SshGroupBucket::Named("dev".to_string()));
                assert_eq!(buckets[0].1.len(), 2);
                assert_eq!(buckets[1].0, SshGroupBucket::Named("Prod".to_string()));
                assert_eq!(buckets[1].1.len(), 2);
                assert_eq!(buckets[2].0, SshGroupBucket::NoGroup);
                assert_eq!(buckets[2].1.len(), 2);
            }
            other => panic!("expected GroupedSubmenus, got {other:?}"),
        }
    }

    #[test]
    fn ssh_menu_label_truncates_overly_long_hostnames() {
        let short = make_profile("prod", None, "10.0.0.1");
        assert_eq!(format_ssh_menu_label(&short), "prod (root@10.0.0.1)");

        let long = make_profile(
            "production-kubernetes-cluster",
            None,
            "k8s-apiserver-internal.us-west-2.example.com",
        );
        let label = format_ssh_menu_label(&long);
        assert_eq!(label.chars().count(), MAX_MENU_LABEL_CHARS);
        assert!(label.ends_with('…'));
    }
}
