//! Reusable UI chrome modules for Termc (titlebar, statusbar, notifications, settings, SSH profiles & modals).

pub mod notifications;
pub mod profiles;
pub mod settings;
pub mod sftp;
pub mod statusbar;
pub mod titlebar;

use cpui::{Color, IconName, Rect, Ui};

/// Palette for the frameless Tabby-style window chrome.
pub struct ChromeColors;

impl ChromeColors {
    pub const TITLEBAR_BG: Color = Color::hex(0x0d1016);
    pub const TAB_ACTIVE_BG: Color = Color::hex(0x14171f);
    pub const TAB_INACTIVE_BG: Color = Color::hex(0x10141c);
    pub const TAB_INACTIVE_HOVER: Color = Color::hex(0x181d28);
    pub const TAB_BORDER: Color = Color::hex(0x272d3b);
    pub const TAB_ACCENT: Color = Color::hex(0x61afef);
    pub const STATUSBAR_BG: Color = Color::hex(0x0d1016);
    pub const BORDER: Color = Color::hex(0x222735);
    pub const TEXT_PRIMARY: Color = Color::hex(0xe2e8f0);
    pub const TEXT_MUTED: Color = Color::hex(0x8892a6);
    pub const STATUS_ONLINE: Color = Color::hex(0x4ade80);
    pub const STATUS_CONNECTING: Color = Color::hex(0xf59e0b);
    pub const STATUS_EXITED: Color = Color::hex(0xf87171);
    pub const WINDOW_BTN_HOVER: Color = Color::hex(0x232938);
    pub const CLOSE_BTN_HOVER: Color = Color::hex(0xdc2626);

    // Shared surface, semantic banner, and contrast tokens across settings,
    // notifications, SFTP, dialogs, and tab chrome.
    pub const CARD_BG: Color = Color::hex(0x161b26);
    pub const PANEL_BG: Color = Color::hex(0x141821);
    pub const ELEVATED_CARD_BG: Color = Color::hex(0x181d27);
    pub const ELEVATED_CARD_HOVER: Color = Color::hex(0x1e2432);
    pub const SFTP_SUBHEADER_BG: Color = Color::hex(0x0f131b);
    pub const SFTP_NOTICE_BG: Color = Color::hex(0x162233);
    pub const SYMLINK_ACCENT: Color = Color::hex(0xc678dd);
    pub const SUCCESS_BG: Color = Color::hex(0x13261d);
    pub const SUCCESS_BORDER: Color = Color::hex(0x234d37);
    pub const INFO_BG: Color = Color::hex(0x1b2434);
    pub const WARNING_BG: Color = Color::hex(0x2d2212);
    pub const WARNING_BORDER: Color = Color::hex(0x5c421c);
    pub const DANGER_BG: Color = Color::hex(0x3a181c);
    pub const DANGER_BORDER: Color = Color::hex(0x6b2830);
    pub const DARK_CONTRAST_TEXT: Color = Color::hex(0x0b0f17);
    pub const WHITE: Color = Color::hex(0xffffff);
    pub const BLACK: Color = Color::hex(0x000000);
    pub const TRANSPARENT: Color = Color::hex(0x000000).alpha(0.0);
}

/// Visual options for [`chrome_icon_button`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct ChromeIconButton {
    pub icon_size: f32,
    pub radius: f32,
    pub active: bool,
    pub disabled: bool,
}

impl Default for ChromeIconButton {
    fn default() -> Self {
        Self {
            icon_size: 14.0,
            radius: 4.0,
            active: false,
            disabled: false,
        }
    }
}

/// Render a compact icon-only chrome button with consistent hover, active,
/// disabled, and accessible label styling.
pub(crate) fn chrome_icon_button(
    ui: &mut Ui<'_>,
    icon: IconName,
    width: u32,
    height: u32,
    label: impl std::fmt::Display,
    opts: ChromeIconButton,
) -> cpui::Response {
    ui.canvas(width, height).aria_label(label).paint(|p| {
        let (w, h) = p.size();
        let hovered = !opts.disabled && p.response().hovered();
        if opts.active {
            let bg = if hovered {
                ChromeColors::TAB_ACCENT.alpha(0.26)
            } else {
                ChromeColors::TAB_ACCENT.alpha(0.18)
            };
            p.rounded(Rect::new(0.0, 0.0, w, h), opts.radius, bg);
        } else if hovered {
            p.rounded(
                Rect::new(0.0, 0.0, w, h),
                opts.radius,
                ChromeColors::WINDOW_BTN_HOVER,
            );
        }
        let icon_color = if opts.disabled {
            ChromeColors::TEXT_MUTED.alpha(0.35)
        } else if opts.active {
            ChromeColors::TAB_ACCENT
        } else if hovered {
            ChromeColors::TEXT_PRIMARY
        } else {
            ChromeColors::TEXT_MUTED
        };
        let icon_size = opts.icon_size;
        p.icon(
            icon,
            Rect::new(
                (w - icon_size) * 0.5,
                (h - icon_size) * 0.5,
                icon_size,
                icon_size,
            ),
            icon_color,
        );
    })
}

/// Truncate `text` with a trailing `…` so its measured width does not exceed `max_width`.
///
/// Shared across the titlebar tab pills, vertical tab rail, settings sidebar, and SFTP file list.
pub(crate) fn truncate_for_width(
    text: &str,
    max_width: f32,
    measure: impl Fn(&str) -> f32,
) -> String {
    if measure(text) <= max_width {
        return text.to_owned();
    }
    let ellipsis = "…";
    let ellipsis_w = measure(ellipsis);
    if ellipsis_w >= max_width {
        return ellipsis.to_owned();
    }
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let next_end = idx + ch.len_utf8();
        if measure(&text[..next_end]) + ellipsis_w > max_width {
            break;
        }
        end = next_end;
    }
    let mut out = String::with_capacity(end + ellipsis.len());
    out.push_str(&text[..end]);
    out.push_str(ellipsis);
    out
}

#[cfg(test)]
mod tests {
    use super::truncate_for_width;

    fn char_width(s: &str) -> f32 {
        s.chars().count() as f32 * 10.0
    }

    #[test]
    fn truncate_for_width_preserves_text_that_fits() {
        assert_eq!(
            truncate_for_width("PowerShell", 100.0, char_width),
            "PowerShell"
        );
        assert_eq!(
            truncate_for_width("PowerShell", 120.0, char_width),
            "PowerShell"
        );
    }

    #[test]
    fn truncate_for_width_truncates_ascii_and_utf8_with_ellipsis() {
        assert_eq!(truncate_for_width("PowerShell", 50.0, char_width), "Powe…");
        assert_eq!(
            truncate_for_width("终端配置管理界面", 40.0, char_width),
            "终端配…"
        );
    }

    #[test]
    fn truncate_for_width_returns_ellipsis_when_width_fits_at_most_ellipsis() {
        assert_eq!(truncate_for_width("PowerShell", 10.0, char_width), "…");
        assert_eq!(truncate_for_width("PowerShell", 5.0, char_width), "…");
    }

    struct LocaleResetGuard;

    impl Drop for LocaleResetGuard {
        fn drop(&mut self) {
            let _ = crate::i18n::apply_locale(crate::i18n::LanguagePreference::Auto);
        }
    }

    #[test]
    fn zh_cn_fixed_containers_fit_localized_labels_without_clipping() {
        use std::path::PathBuf;

        use cpui::{App, Context, Font, Offscreen, Theme, Ui};

        use crate::i18n::{LanguagePreference, apply_locale, t};
        use crate::profile::{SshAuthMethod, SshProfile};
        use crate::session::ShellProfile;
        use crate::settings::AppSettings;
        use crate::sftp::{
            SftpEntry, SftpEntryKind, TransferDirection, TransferItem, TransferStatus,
        };
        use crate::tabs::{TabColor, TabGroupId, TabId};
        use crate::ui::ChromeColors;
        use crate::ui::notifications::{
            NOTIFICATION_PANEL_WIDTH, NOTIFICATION_TOAST_WIDTH, NotificationCenter,
            NotificationLevel, render_notifications_overlay,
        };
        use crate::ui::profiles::{ProfileFormState, ProfileNotice, ProfilePanelState};
        use crate::ui::settings::{
            SETTINGS_SIDEBAR_WIDTH, SettingsCategory, SettingsViewContext, SettingsViewState,
            render_settings_view,
        };
        use crate::ui::sftp::{PaneSftpState, SFTP_SIDEBAR_WIDTH};
        use crate::ui::statusbar::{STATUSBAR_HEIGHT, StatusbarView, render_statusbar};
        use crate::ui::titlebar::{
            TabGroupView, TabItemView, TitlebarDragContext, VERTICAL_RAIL_EXPANDED_WIDTH,
            render_titlebar, render_vertical_rail,
        };

        let _reset = LocaleResetGuard;
        apply_locale(LanguagePreference::ZhCn);

        // Verify shell display name and newly added localization keys in zh-CN.
        let cmd_shell = ShellProfile {
            id: "cmd".into(),
            name: "Command Prompt".into(),
            program: "cmd.exe".into(),
            args: vec![],
            cwd: None,
        };
        assert_eq!(cmd_shell.display_name(), "命令提示符");
        assert_eq!(
            t!("settings_pages.hotkeys.keys.local_select"),
            "Shift+点击 / 拖动"
        );
        assert_eq!(
            t!("sftp.notices.created_folder", name = "docs"),
            "已创建文件夹 docs"
        );
        assert_eq!(t!("sftp.errors.session_closed"), "SFTP 会话已关闭");
        assert_eq!(
            t!("app.terminal.authenticating_as", user = "ops"),
            "正在以 ops 身份验证…"
        );

        struct FitMeasureHarness {
            checked: bool,
        }

        impl App for FitMeasureHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                let fs = ui.font_system();

                // 1. Settings sidebar: all category labels fit alongside a 3-digit count badge
                //    in both zh-CN and en without truncation.
                let sidebar_canvas_w = SETTINGS_SIDEBAR_WIDTH - 20.0;
                let badge_w = (fs.measure(Font::ui(10.5), "999") + 8.0).max(18.0);
                let sidebar_avail = sidebar_canvas_w - 32.0 - badge_w - 14.0;
                for pref in [LanguagePreference::ZhCn, LanguagePreference::En] {
                    apply_locale(pref);
                    for &cat in SettingsCategory::ALL {
                        let label = cat.label();
                        let w = fs.measure(Font::ui(12.0), &label);
                        assert!(
                            w <= sidebar_avail,
                            "settings sidebar label {label:?} ({w:.1}px) overflows available {sidebar_avail:.1}px in {pref:?}"
                        );
                    }
                }
                apply_locale(LanguagePreference::ZhCn);

                // 2. Settings About label column (170px).
                for key in [
                    "settings_pages.about.language",
                    "settings_pages.about.ui_framework",
                    "settings_pages.about.terminal_engine",
                    "settings_pages.about.ssh_sftp",
                ] {
                    let label = t!(key);
                    let w = fs.measure(Font::ui(12.0), &label);
                    assert!(
                        w <= 160.0,
                        "about label {label:?} ({w:.1}px) too tight for 170px column"
                    );
                }

                // 3. Settings Terminal default shell select width (>= 260px & fits auto Windows PowerShell).
                let auto_win_ps = t!(
                    "settings_pages.terminal.auto_shell",
                    name = "Windows PowerShell"
                );
                let auto_cmd = t!("settings_pages.terminal.auto_shell", name = "命令提示符");
                let font_14 = Font::ui(14.0);
                assert!(fs.measure(font_14, &auto_win_ps) + 58.0 >= 200.0);
                assert!(fs.measure(font_14, &auto_cmd) + 58.0 <= 260.0);

                // 4. Profiles form Port column (96px).
                let port_label = t!("profiles.form.port");
                assert!(fs.measure(Font::ui(12.0), &port_label) <= 84.0);

                // 5. Vertical rail expanded (200px): header & launcher row labels fit cleanly.
                let rail_inner_w = VERTICAL_RAIL_EXPANDED_WIDTH - 1.0 - 8.0;
                let tabs_w = fs.measure(Font::ui(11.5), &t!("titlebar.rail.tabs"));
                let drop_w = fs.measure(Font::ui(10.5), &t!("titlebar.rail.drop"));
                assert!(
                    32.0 + 6.0 + tabs_w + 6.0 + 24.0 + 6.0 + drop_w + 12.0 <= rail_inner_w,
                    "vertical rail header overflows {rail_inner_w}px"
                );
                let launcher_avail = rail_inner_w - 30.5 - 8.0;
                for label in [t!("titlebar.new_tab"), t!("titlebar.rail.new_session")] {
                    let w = fs.measure(Font::ui(12.0), &label);
                    assert!(
                        w <= launcher_avail,
                        "vertical rail launcher label {label:?} ({w:.1}px) overflows {launcher_avail:.1}px"
                    );
                }

                // 6. SFTP sidebar (380px): sort headers & transfer header fit easily.
                let sort_w = fs.measure(Font::ui(12.0), &format!("{} ↑", t!("sftp.sort.name")))
                    + fs.measure(Font::ui(12.0), &t!("sftp.sort.size"))
                    + fs.measure(Font::ui(12.0), &t!("sftp.sort.modified"))
                    + 84.0;
                assert!(
                    sort_w <= SFTP_SIDEBAR_WIDTH - 20.0,
                    "SFTP sort bar ({sort_w:.1}px) overflows sidebar ({SFTP_SIDEBAR_WIDTH}px)"
                );
                let transfer_hdr_w = fs
                    .measure(Font::ui(11.0), &t!("sftp.transfers.header", count = 99))
                    + fs.measure(Font::ui(12.0), &t!("sftp.transfers.clear"))
                    + 48.0;
                assert!(
                    transfer_hdr_w <= SFTP_SIDEBAR_WIDTH - 16.0,
                    "SFTP transfer header ({transfer_hdr_w:.1}px) overflows sidebar"
                );

                // 7. Notifications panel (420px) & toast (400px).
                let notif_hdr_w = 13.0
                    + fs.measure(Font::ui(12.0), &t!("notifications.title"))
                    + 28.0
                    + fs.measure(Font::ui(12.0), &t!("notifications.clear_all"))
                    + 24.0
                    + 22.0
                    + 48.0;
                assert!(
                    notif_hdr_w <= NOTIFICATION_PANEL_WIDTH,
                    "notification header ({notif_hdr_w:.1}px) overflows {NOTIFICATION_PANEL_WIDTH}px"
                );
                let toast_hdr_w = 14.0
                    + fs.measure(Font::ui(12.0), &t!("notifications.session_error.ssh_auth"))
                    + fs.measure(Font::ui(10.5), &t!("notifications.age.minutes", count = 59))
                    + 64.0;
                assert!(
                    toast_hdr_w <= NOTIFICATION_TOAST_WIDTH,
                    "notification toast header ({toast_hdr_w:.1}px) overflows {NOTIFICATION_TOAST_WIDTH}px"
                );

                // 8. Statusbar: all zh-CN labels fit cleanly at 1000px width.
                let sb_total = fs.measure(Font::ui(11.0), &t!("statusbar.status.disconnected"))
                    + fs.measure(
                        Font::ui(11.0),
                        &t!(
                            "statusbar.tab_meta",
                            index = 12,
                            count = 12,
                            target = "SSH · deploy@prod:22"
                        ),
                    )
                    + fs.measure(Font::ui(11.0), &t!("statusbar.scrollback", lines = 120))
                    + fs.measure(Font::ui(11.0), &t!("statusbar.reconnect"))
                    + fs.measure(Font::ui(11.0), &t!("statusbar.sftp"))
                    + fs.measure(Font::ui(11.0), "100x30 · 14px")
                    + 180.0;
                assert!(
                    sb_total <= 1000.0,
                    "statusbar items ({sb_total:.1}px) exceed 1000px window"
                );

                self.checked = true;
            }
        }

        let mut measure_app = FitMeasureHarness { checked: false };
        let mut target = Offscreen::new(1000.0, 680.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.frame(&mut target, &mut measure_app);
        assert!(measure_app.checked);

        // Render Hotkeys and About in zh-CN and verify their cards paint visible non-background pixels
        // (regression guard against `.overflow_hidden()` collapsing Fit-height cards to 0px).
        let shells = vec![
            ShellProfile {
                id: "windows-powershell".into(),
                name: "Windows PowerShell".into(),
                program: "powershell".into(),
                args: vec![],
                cwd: None,
            },
            cmd_shell,
        ];
        let profiles = vec![SshProfile {
            id: "p1".into(),
            name: "生产 API".into(),
            group: Some("SSH Config".into()),
            host: "prod.example.com".into(),
            port: 22,
            username: "deploy".into(),
            auth: SshAuthMethod::Password,
            keepalive_secs: 30,
        }];
        let groups = vec!["SSH Config".into()];
        let settings_path = PathBuf::from(r"C:\Users\test\AppData\Roaming\Termc\settings.toml");
        let profiles_path = PathBuf::from(r"C:\Users\test\AppData\Roaming\Termc\profiles.toml");

        struct SettingsRenderHarness {
            state: SettingsViewState,
            profile_panel: ProfilePanelState,
            settings: AppSettings,
            shells: Vec<ShellProfile>,
            profiles: Vec<SshProfile>,
            groups: Vec<String>,
            settings_path: PathBuf,
            profiles_path: PathBuf,
        }
        impl App for SettingsRenderHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.set_locale(cpui::Locale::zh_cn());
                let ctx = SettingsViewContext {
                    settings: &self.settings,
                    available_shells: &self.shells,
                    default_shell: &self.shells[0],
                    ssh_profiles: &self.profiles,
                    ssh_groups: &self.groups,
                    settings_path: &self.settings_path,
                    profiles_path: &self.profiles_path,
                };
                let _ = render_settings_view(ui, &mut self.state, &mut self.profile_panel, &ctx);
            }
        }

        for cat in [SettingsCategory::Hotkeys, SettingsCategory::About] {
            let mut s_app = SettingsRenderHarness {
                state: SettingsViewState {
                    open: true,
                    active_category: cat,
                    ..Default::default()
                },
                profile_panel: ProfilePanelState {
                    notice: Some(ProfileNotice::success("ok")),
                    form: Some(ProfileFormState::default()),
                    ..Default::default()
                },
                settings: AppSettings {
                    language: LanguagePreference::ZhCn,
                    ..Default::default()
                },
                shells: shells.clone(),
                profiles: profiles.clone(),
                groups: groups.clone(),
                settings_path: settings_path.clone(),
                profiles_path: profiles_path.clone(),
            };
            let mut s_ctx = Context::new(Theme::dark());
            s_ctx.frame(&mut target, &mut s_app);
            s_ctx.frame(&mut target, &mut s_app);
            let snap = target.snapshot();
            // Check lower content pane region (x >= 260, y in 260..520) has non-background card/text pixels.
            let bg = ChromeColors::TAB_ACTIVE_BG;
            let bg_r = (bg.r * 255.0).round() as i32;
            let bg_g = (bg.g * 255.0).round() as i32;
            let bg_b = (bg.b * 255.0).round() as i32;
            let mut non_bg = 0usize;
            for y in 260..520 {
                for x in 260..900 {
                    let px = snap.pixels[y * snap.width as usize + x];
                    let r = ((px >> 16) & 0xff) as i32;
                    let g = ((px >> 8) & 0xff) as i32;
                    let b = (px & 0xff) as i32;
                    if (r - bg_r).abs() > 8 || (g - bg_g).abs() > 8 || (b - bg_b).abs() > 8 {
                        non_bg += 1;
                    }
                }
            }
            assert!(
                non_bg > 500,
                "Settings {:?} lower content pane rendered blank (only {non_bg} non-bg pixels)",
                cat
            );
        }

        // Render connected SFTP sidebar + titlebar + vertical rail + statusbar + notifications in zh-CN.
        struct FullChromeHarness {
            sftp: PaneSftpState,
            notifs: NotificationCenter,
            shells: Vec<ShellProfile>,
            profiles: Vec<SshProfile>,
            bell_rect: cpui::Rect,
        }
        impl App for FullChromeHarness {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.set_locale(cpui::Locale::zh_cn());
                let tabs = vec![TabItemView {
                    id: TabId(1),
                    title: "生产 API".into(),
                    detail: "SSH · deploy@prod.example.com:22".into(),
                    color: Some(TabColor::Blue),
                    group_id: Some(TabGroupId(1)),
                    is_ssh: true,
                    active: true,
                    alive: false,
                    connecting: false,
                    hidden: false,
                }];
                let tgroups = vec![TabGroupView {
                    id: TabGroupId(1),
                    name: "生产环境集群".into(),
                    color: TabColor::Blue,
                    collapsed: false,
                    tab_count: 1,
                    contains_active_tab: true,
                }];
                let drag_ctx = TitlebarDragContext::default();
                ui.column()
                    .fill()
                    .bg(ChromeColors::TAB_ACTIVE_BG)
                    .children(|ui| {
                        let _ = render_titlebar(
                            ui,
                            &tabs,
                            &tgroups,
                            true,
                            false,
                            false,
                            true,
                            true,
                            &drag_ctx,
                            &self.shells,
                            &self.shells[0],
                            &self.profiles,
                        );
                        ui.row().fill().children(|ui| {
                            let _ = render_vertical_rail(
                                ui,
                                &tabs,
                                &tgroups,
                                false,
                                true,
                                false,
                                &drag_ctx,
                                &self.shells,
                                &self.shells[0],
                                &self.profiles,
                            );
                            ui.column().fill().children(|_| {});
                            ui.column()
                                .w(SFTP_SIDEBAR_WIDTH)
                                .h_fill()
                                .bg(ChromeColors::TAB_INACTIVE_BG)
                                .children(|ui| {
                                    let mut act = None;
                                    crate::ui::sftp::render_connected_preview_for_test(
                                        ui,
                                        &mut self.sftp,
                                        &mut act,
                                    );
                                });
                        });
                        let view = StatusbarView {
                            target_label: "SSH · deploy@prod.example.com:22",
                            is_ssh: true,
                            sftp_open: true,
                            tab_index: 0,
                            tab_count: 1,
                            cols: 100,
                            rows: 30,
                            font_size: 14.0,
                            alive: false,
                            connected: false,
                            has_error: true,
                            scroll_offset: 42,
                            unread_notifications: 100,
                            highest_unread_level: Some(NotificationLevel::Error),
                            notifications_open: self.notifs.is_panel_open(),
                        };
                        let out = render_statusbar(ui, &view);
                        self.bell_rect = out.bell_rect;
                    });
                let _ = render_notifications_overlay(ui, &mut self.notifs, STATUSBAR_HEIGHT);
            }
        }

        let mut notifs = NotificationCenter::new();
        notifs.error("SSH 连接失败", "连接超时", Some("生产 API".into()));
        notifs.open_panel();
        let mut full = FullChromeHarness {
            sftp: PaneSftpState {
                current_dir: "/home/deploy".into(),
                path_input: "/home/deploy".into(),
                entries: vec![SftpEntry {
                    name: "config.toml".into(),
                    full_path: "/home/deploy/config.toml".into(),
                    kind: SftpEntryKind::File,
                    size: 1024,
                    mtime: Some(1_700_000_000),
                    permissions: Some(0o644),
                }],
                transfers: vec![TransferItem {
                    id: 1,
                    direction: TransferDirection::Upload,
                    file_name: "deploy.tar.gz".into(),
                    local_path: PathBuf::from("deploy.tar.gz"),
                    remote_path: "/home/deploy/deploy.tar.gz".into(),
                    bytes_done: 512,
                    total_bytes: Some(1024),
                    status: TransferStatus::Running,
                }],
                ..PaneSftpState::default()
            },
            notifs,
            shells,
            profiles,
            bell_rect: cpui::Rect::default(),
        };
        let mut full_ctx = Context::new(Theme::dark());
        full_ctx.frame(&mut target, &mut full);
        full_ctx.frame(&mut target, &mut full);
        assert!(
            full.bell_rect.right() <= 1000.0 && full.bell_rect.w >= 32.0,
            "statusbar 99+ notification bell rect {:?} must stay within 1000px window",
            full.bell_rect
        );
    }
}
