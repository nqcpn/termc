use super::super::*;
use super::{TrackingBackend, click_rect, make_test_ssh_profile};
use crate::terminal::state::{GridSize, TerminalState};
use cpui::{Context, Key, Offscreen, Shortcut, Theme};

#[test]
fn offscreen_settings_open_close_gear_button_ctrl_comma_esc_and_focus_isolation() {
    use crate::session::{PtySize, SessionBackend, SessionEvent};
    use crate::ui::settings::SettingsCategory;
    use parking_lot::Mutex;

    struct RecordingBackend {
        written: Arc<Mutex<Vec<Vec<u8>>>>,
    }
    impl SessionBackend for RecordingBackend {
        fn write(&self, data: &[u8]) -> std::io::Result<()> {
            self.written.lock().push(data.to_vec());
            Ok(())
        }
        fn resize(&self, _size: PtySize) -> std::io::Result<()> {
            Ok(())
        }
        fn try_recv(&self) -> Option<SessionEvent> {
            None
        }
        fn is_alive(&self) -> bool {
            true
        }
        fn close(&self) {}
    }

    let written = Arc::new(Mutex::new(Vec::new()));
    let mut app = TermcApp::new();
    app.window.initialized = true;
    let term = TerminalState::new(
        "focus-test",
        GridSize::new(80, 24),
        Box::new(RecordingBackend {
            written: Arc::clone(&written),
        }),
    );
    app.window
        .tabs
        .add_tab(app.services.default_shell.clone(), term);

    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    assert!(app.window.viewport.terminal_focused);
    assert!(!app.window.overlays.settings.open);

    // 1. Open Settings via Horizontal titlebar gear button.
    let gear = app.window.settings_button_rect;
    assert!(gear.w > 0.0 && gear.h > 0.0);
    click_rect(&mut ctx, &mut target, &mut app, gear);
    assert!(app.window.overlays.settings.open);
    assert_eq!(
        app.window.overlays.settings.active_category,
        SettingsCategory::Appearance
    );
    assert!(!app.window.viewport.terminal_focused);

    // Typing text and pressing keys while Settings is open must NOT leak to the PTY.
    written.lock().clear();
    ctx.input.text = "echo leaked".to_string();
    ctx.input.push_shortcut(Shortcut::new(Key::Enter));
    ctx.frame(&mut target, &mut app);
    ctx.input.text.clear();
    assert!(
        written.lock().is_empty(),
        "terminal must receive zero keystrokes while Settings is open, got {:?}",
        *written.lock()
    );

    // Switch to SFTP category, close via Esc, verify focus returns to terminal.
    let sftp_cat = app
        .window
        .overlays
        .settings
        .category_rects
        .iter()
        .find(|(c, _)| *c == SettingsCategory::Sftp)
        .map(|(_, r)| *r)
        .expect("SFTP category rect");
    click_rect(&mut ctx, &mut target, &mut app, sftp_cat);
    assert_eq!(
        app.window.overlays.settings.active_category,
        SettingsCategory::Sftp
    );

    ctx.input.push_key(Key::Escape);
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    assert!(!app.window.overlays.settings.open);
    assert!(
        app.window.viewport.terminal_focused,
        "closing Settings must restore terminal focus"
    );

    // 2. Re-open with Ctrl+, -> remembers last active category (SFTP), then close with Ctrl+,.
    ctx.input.push_shortcut(Shortcut::command(','));
    ctx.frame(&mut target, &mut app);
    assert!(app.window.overlays.settings.open);
    assert_eq!(
        app.window.overlays.settings.active_category,
        SettingsCategory::Sftp
    );

    ctx.input.push_shortcut(Shortcut::command(','));
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    assert!(!app.window.overlays.settings.open);
    assert!(app.window.viewport.terminal_focused);

    // 3. Switch to Vertical Tabs and toggle Settings via Vertical compact titlebar gear button.
    app.window.vertical_tabs = true;
    ctx.frame(&mut target, &mut app);
    let vgear = app.window.settings_button_rect;
    assert!(vgear.w > 0.0 && vgear.h > 0.0);
    click_rect(&mut ctx, &mut target, &mut app, vgear);
    assert!(app.window.overlays.settings.open);
    click_rect(&mut ctx, &mut target, &mut app, vgear);
    ctx.frame(&mut target, &mut app);
    assert!(!app.window.overlays.settings.open);
    assert!(app.window.viewport.terminal_focused);

    app.window.tabs.close_all();
}

#[test]
fn offscreen_titlebar_profiles_and_settings_buttons_toggle_and_switch_in_both_modes() {
    use crate::ui::settings::SettingsCategory;

    let mut app = TermcApp::new();
    app.window.initialized = true;
    app.services
        .profile_store
        .upsert(make_test_ssh_profile("prod-1", "10.0.0.1"));
    app.window.overlays.profile_panel.search_query = "stale-filter".to_string();
    app.window.overlays.profile_panel.selected_group = Some("Missing".to_string());

    let (b1, _, _) = TrackingBackend::new();
    app.window.tabs.add_tab(
        app.services.default_shell.clone(),
        TerminalState::new("Local".to_string(), GridSize::new(80, 24), b1),
    );

    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app);

    for vertical in [false, true] {
        app.window.vertical_tabs = vertical;
        ctx.frame(&mut target, &mut app);

        let profiles_btn = app.window.profiles_button_rect;
        let settings_btn = app.window.settings_button_rect;
        assert!(profiles_btn.w > 0.0 && settings_btn.w > 0.0);
        assert!(profiles_btn.right() < settings_btn.x);

        // Click Profiles button -> opens directly to Profiles, clears filters, focuses search.
        app.window.overlays.profile_panel.search_query = "stale".to_string();
        app.window.overlays.profile_panel.selected_group = Some("Old".to_string());
        click_rect(&mut ctx, &mut target, &mut app, profiles_btn);
        assert!(app.window.overlays.settings.open);
        assert_eq!(
            app.window.overlays.settings.active_category,
            SettingsCategory::Profiles
        );
        assert!(app.window.overlays.profile_panel.search_query.is_empty());
        assert_eq!(app.window.overlays.profile_panel.selected_group, None);
        assert!(app.window.overlays.profile_panel.search_was_focused);

        // Click Profiles button again -> closes Settings cleanly and restores terminal focus.
        click_rect(&mut ctx, &mut target, &mut app, profiles_btn);
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.overlays.settings.open);
        assert!(app.window.viewport.terminal_focused);

        // Open Settings via gear -> opens to last non-Profiles category.
        let expected_settings_cat = if vertical {
            SettingsCategory::Sftp
        } else {
            SettingsCategory::Appearance
        };
        click_rect(&mut ctx, &mut target, &mut app, settings_btn);
        assert!(app.window.overlays.settings.open);
        assert_eq!(
            app.window.overlays.settings.active_category,
            expected_settings_cat
        );

        // Switch to SFTP category, then click Profiles -> switches straight to Profiles.
        let sftp_cat = app
            .window
            .overlays
            .settings
            .category_rects
            .iter()
            .find(|(c, _)| *c == SettingsCategory::Sftp)
            .map(|(_, r)| *r)
            .expect("SFTP category rect");
        click_rect(&mut ctx, &mut target, &mut app, sftp_cat);
        assert_eq!(
            app.window.overlays.settings.active_category,
            SettingsCategory::Sftp
        );

        click_rect(&mut ctx, &mut target, &mut app, profiles_btn);
        assert!(app.window.overlays.settings.open);
        assert_eq!(
            app.window.overlays.settings.active_category,
            SettingsCategory::Profiles
        );

        // Click Settings gear while viewing Profiles -> switches back to Sftp (last non-Profiles).
        click_rect(&mut ctx, &mut target, &mut app, settings_btn);
        assert!(app.window.overlays.settings.open);
        assert_eq!(
            app.window.overlays.settings.active_category,
            SettingsCategory::Sftp
        );

        // Click Settings gear again -> closes Settings cleanly.
        click_rect(&mut ctx, &mut target, &mut app, settings_btn);
        ctx.frame(&mut target, &mut app);
        assert!(!app.window.overlays.settings.open);
        assert!(app.window.viewport.terminal_focused);
    }

    app.window.tabs.close_all();
}

#[test]
fn offscreen_settings_ctrl_shift_p_profiles_search_inline_form_esc_guard() {
    use crate::ui::settings::SettingsCategory;

    let mut app = TermcApp::new();
    app.window.initialized = true;
    app.services
        .profile_store
        .upsert(make_test_ssh_profile("prod-1", "10.0.0.1"));
    app.window.overlays.profile_panel.search_query = "stale-filter".to_string();
    app.window.overlays.profile_panel.selected_group = Some("Missing".to_string());

    let (b1, _, _) = TrackingBackend::new();
    app.window.tabs.add_tab(
        app.services.default_shell.clone(),
        TerminalState::new("Local".to_string(), GridSize::new(80, 24), b1),
    );

    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app);

    // Ctrl+Shift+P opens Settings directly to Profiles, clears stale filters, focuses search.
    ctx.input.push_shortcut(Shortcut::command('p').shift());
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    assert!(app.window.overlays.settings.open);
    assert_eq!(
        app.window.overlays.settings.active_category,
        SettingsCategory::Profiles
    );
    assert!(app.window.overlays.profile_panel.search_query.is_empty());
    assert_eq!(app.window.overlays.profile_panel.selected_group, None);
    assert!(app.window.overlays.profile_panel.search_was_focused);
    assert!(!app.window.viewport.terminal_focused);

    // Open inline New Profile form: pressing Esc must NOT close Settings while inside the form.
    let new_btn = app
        .window
        .overlays
        .settings
        .content_rects
        .new_profile_btn
        .expect("new profile btn");
    click_rect(&mut ctx, &mut target, &mut app, new_btn);
    assert!(app.window.overlays.profile_panel.form.is_some());

    ctx.input.push_key(Key::Escape);
    ctx.frame(&mut target, &mut app);
    assert!(
        app.window.overlays.settings.open,
        "Esc must not close Settings while inside the inline profile form"
    );
    assert!(app.window.overlays.profile_panel.form.is_some());

    // Dismiss form, then Esc closes Settings cleanly.
    app.window.overlays.profile_panel.form = None;
    ctx.frame(&mut target, &mut app);
    ctx.input.push_key(Key::Escape);
    ctx.frame(&mut target, &mut app);
    assert!(!app.window.overlays.settings.open);

    app.window.tabs.close_all();
}

#[test]
fn offscreen_settings_edit_live_apply_persistence_reload_and_save_error_notification() {
    use crate::ui::settings::SettingsCategory;

    let dir =
        std::env::temp_dir().join(format!("termc_settings_app_persist_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let settings_path = dir.join("settings.toml");

    let mut app =
        TermcApp::new_with_settings_store(SettingsStore::load_from(settings_path.clone()));
    app.window.initialized = true;
    let (b1, _, _) = TrackingBackend::new();
    app.window.tabs.add_tab(
        app.services.default_shell.clone(),
        TerminalState::new("Local".to_string(), GridSize::new(80, 24), b1),
    );

    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app);

    // Open Settings (Appearance).
    ctx.input.push_shortcut(Shortcut::command(','));
    ctx.frame(&mut target, &mut app);
    assert!(app.window.overlays.settings.open);

    // 1. Appearance: toggle Vertical Tabs and Collapse Vertical Rail.
    let vert_btn = app
        .window
        .overlays
        .settings
        .content_rects
        .vertical_tabs_btn
        .expect("vertical btn");
    click_rect(&mut ctx, &mut target, &mut app, vert_btn);
    assert!(app.window.vertical_tabs);
    assert!(app.services.settings_store.settings().default_vertical_tabs);

    let collapse_sw = app
        .window
        .overlays
        .settings
        .content_rects
        .collapse_rail_switch
        .expect("collapse switch");
    click_rect(&mut ctx, &mut target, &mut app, collapse_sw);
    assert!(app.window.vertical_rail_collapsed);
    assert!(
        app.services
            .settings_store
            .settings()
            .default_vertical_rail_collapsed
    );

    // 2. Terminal: font +1, cursor blink off, scrollback 50000, default shell update.
    let term_cat = app
        .window
        .overlays
        .settings
        .category_rects
        .iter()
        .find(|(c, _)| *c == SettingsCategory::Terminal)
        .map(|(_, r)| *r)
        .expect("Terminal category");
    click_rect(&mut ctx, &mut target, &mut app, term_cat);

    let plus_btn = app
        .window
        .overlays
        .settings
        .content_rects
        .font_plus_btn
        .expect("font plus");
    click_rect(&mut ctx, &mut target, &mut app, plus_btn);
    assert_eq!(app.window.font_size, 15.0);
    assert_eq!(app.services.settings_store.settings().font_size, 15.0);

    let blink_sw = app
        .window
        .overlays
        .settings
        .content_rects
        .cursor_blink_switch
        .expect("cursor blink switch");
    click_rect(&mut ctx, &mut target, &mut app, blink_sw);
    assert!(!app.window.cursor_blink);
    assert!(!app.services.settings_store.settings().cursor_blink);

    let scroll_50k = app
        .window
        .overlays
        .settings
        .content_rects
        .scrollback_presets
        .iter()
        .find(|(n, _)| *n == 50_000)
        .map(|(_, r)| *r)
        .expect("50000 preset");
    click_rect(&mut ctx, &mut target, &mut app, scroll_50k);
    assert_eq!(
        app.services.settings_store.settings().scrollback_lines,
        50_000
    );

    let reset_btn = app
        .window
        .overlays
        .settings
        .content_rects
        .font_reset_btn
        .expect("font reset");
    click_rect(&mut ctx, &mut target, &mut app, reset_btn);
    assert_eq!(app.window.font_size, 14.0);
    assert_eq!(app.services.settings_store.settings().font_size, 14.0);
    // Set font to 16.0 so reload check verifies non-default font_size too.
    click_rect(&mut ctx, &mut target, &mut app, plus_btn);
    click_rect(&mut ctx, &mut target, &mut app, plus_btn);
    assert_eq!(app.window.font_size, 16.0);

    // Select second shell if available via Settings update path.
    if let Some(alt_shell) = app.services.available_shells.get(1).cloned() {
        app.update_settings(|s| s.default_shell_id = Some(alt_shell.id.clone()));
        app.services.sync_default_shell();
        assert_eq!(app.services.default_shell.id, alt_shell.id);
    }

    // 3. SFTP: toggle default show hidden files on.
    let sftp_cat = app
        .window
        .overlays
        .settings
        .category_rects
        .iter()
        .find(|(c, _)| *c == SettingsCategory::Sftp)
        .map(|(_, r)| *r)
        .expect("SFTP category");
    click_rect(&mut ctx, &mut target, &mut app, sftp_cat);
    let hidden_sw = app
        .window
        .overlays
        .settings
        .content_rects
        .sftp_show_hidden_switch
        .expect("sftp hidden switch");
    click_rect(&mut ctx, &mut target, &mut app, hidden_sw);
    assert!(app.services.settings_store.settings().sftp_show_hidden);

    // 4. Reload a fresh TermcApp from settings.toml and verify initialization!
    assert!(settings_path.exists());
    let reloaded =
        TermcApp::new_with_settings_store(SettingsStore::load_from(settings_path.clone()));
    assert!(reloaded.window.vertical_tabs);
    assert!(reloaded.window.vertical_rail_collapsed);
    assert_eq!(reloaded.window.font_size, 16.0);
    assert!(!reloaded.window.cursor_blink);
    assert_eq!(
        reloaded.services.settings_store.settings().scrollback_lines,
        50_000
    );
    assert!(reloaded.services.settings_store.settings().sftp_show_hidden);
    if let Some(alt_shell) = app.services.available_shells.get(1) {
        assert_eq!(reloaded.services.default_shell.id, alt_shell.id);
    }

    // Verify newly initialized SFTP sidebar inherits sftp_show_hidden == true.
    let mut reloaded = reloaded;
    reloaded.window.initialized = true;
    let (b_ssh, _, _) = TrackingBackend::new();
    let ssh_tab = reloaded.window.tabs.add_ssh_tab(
        make_test_ssh_profile("ssh-hidden", "10.0.0.9"),
        TerminalState::new("SSH".to_string(), GridSize::new(80, 24), b_ssh),
    );
    assert!(reloaded.window.tabs.set_tab_sftp_open(ssh_tab, true));
    let ssh_pane = reloaded.window.tabs.active_pane().unwrap().id;
    ctx.frame(&mut target, &mut reloaded);
    assert!(
        reloaded.window.sftp_states[&ssh_pane].show_hidden,
        "newly opened SFTP sidebar must inherit sftp_show_hidden from settings"
    );
    reloaded.window.tabs.close_all();

    // 5. Save failure routes an error notification into NotificationCenter.
    let blocker_file = dir.join("not_a_dir");
    std::fs::write(&blocker_file, b"x").expect("write blocker file");
    app.services.settings_store = SettingsStore::load_from(blocker_file.join("settings.toml"));
    app.window.notifications.clear();
    app.update_settings(|s| s.sftp_show_hidden = false);
    assert_eq!(app.window.notifications.len(), 1);
    assert_eq!(
        app.window.notifications.items()[0].title,
        "Settings Save Failed"
    );

    app.window.tabs.close_all();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn offscreen_settings_profiles_create_search_connect_and_block_sftp_drops() {
    use crate::profile::{MemoryCredentialStore, ProfileStore};
    use crate::ui::settings::SettingsCategory;

    let dir = std::env::temp_dir().join(format!(
        "termc_settings_profiles_e2e_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let profiles_path = dir.join("profiles.toml");
    let drop_file = dir.join("upload.txt");
    std::fs::write(&drop_file, b"hello").expect("write drop file");

    let mut app = TermcApp::new();
    app.window.initialized = true;
    app.services.profile_store = ProfileStore::load(profiles_path.clone());
    app.services.credentials = Arc::new(MemoryCredentialStore::default());

    // Start on an SSH tab with SFTP open so we can verify inbound drops are blocked
    // while Settings covers the workspace.
    let (b_ssh, _, _) = TrackingBackend::new();
    let ssh_tab = app.window.tabs.add_ssh_tab(
        make_test_ssh_profile("existing-ssh", "10.0.0.5"),
        TerminalState::new("SSH".to_string(), GridSize::new(80, 24), b_ssh),
    );
    assert!(app.window.tabs.set_tab_sftp_open(ssh_tab, true));

    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);

    // Open Settings directly to Profiles via Ctrl+Shift+P.
    ctx.input.push_shortcut(Shortcut::command('p').shift());
    ctx.frame(&mut target, &mut app);
    assert!(app.window.overlays.settings.open);
    assert_eq!(
        app.window.overlays.settings.active_category,
        SettingsCategory::Profiles
    );

    // Drop a file over the old SFTP sidebar region while Settings is open -> must NOT trigger SFTP notice/error.
    ctx.input.pointer = Some((950.0, 300.0));
    ctx.input.dropped = vec![drop_file.clone()];
    ctx.frame(&mut target, &mut app);
    ctx.input.dropped.clear();
    let pane_id = app.window.tabs.active_pane().unwrap().id;
    assert!(
        app.window.sftp_states[&pane_id].notice.is_none()
            && app.window.sftp_states[&pane_id].error.is_none(),
        "inbound SFTP file drops must be blocked while Settings is open"
    );

    // Click "+ New Profile", fill out form, click "Save Profile".
    let new_btn = app
        .window
        .overlays
        .settings
        .content_rects
        .new_profile_btn
        .expect("new profile btn");
    click_rect(&mut ctx, &mut target, &mut app, new_btn);
    let form = app
        .window
        .overlays
        .profile_panel
        .form
        .as_mut()
        .expect("inline profile form");
    form.name = "Staging Box".to_string();
    form.group = "Staging".to_string();
    form.host = "staging.internal".to_string();
    form.port = "2222".to_string();
    form.username = "deploy".to_string();
    ctx.frame(&mut target, &mut app);

    let save_rect = app
        .window
        .overlays
        .profile_panel
        .form
        .as_ref()
        .and_then(|f| f.save_btn_rect)
        .expect("save btn rect");
    click_rect(&mut ctx, &mut target, &mut app, save_rect);
    assert!(app.window.overlays.profile_panel.form.is_none());
    assert_eq!(app.services.profile_store.profiles().len(), 1);
    assert!(profiles_path.exists());
    let saved_id = app.services.profile_store.profiles()[0].id.clone();

    // Filter search for "staging", verify Connect button is present, and click Connect.
    app.window.overlays.profile_panel.search_query = "staging".to_string();
    ctx.frame(&mut target, &mut app);
    let connect_rect = app
        .window
        .overlays
        .settings
        .content_rects
        .profile_connect_btns
        .iter()
        .find(|(id, _)| id == &saved_id)
        .map(|(_, r)| *r)
        .expect("connect btn rect for Staging Box");
    click_rect(&mut ctx, &mut target, &mut app, connect_rect);

    // Connecting closes Settings and opens the secret prompt dialog (no password stored yet).
    assert!(!app.window.overlays.settings.open);
    assert!(
        app.window.overlays.secret_prompt.is_some(),
        "Connect on password profile without stored secret should open secret prompt"
    );
    assert_eq!(
        app.window
            .overlays
            .secret_prompt
            .as_ref()
            .unwrap()
            .profile
            .host,
        "staging.internal"
    );

    app.window.tabs.close_all();
    let _ = std::fs::remove_dir_all(&dir);
}

struct ScopedTempDir {
    path: std::path::PathBuf,
}

impl ScopedTempDir {
    fn new(label: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "termc_session_app_test_{label}_{}_{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for ScopedTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn seed_stale_session_snapshot(session_path: &std::path::Path, shell_id: &str, title: &str) {
    use crate::settings::{SavedTab, SavedTabTarget, SavedWindow, SessionSnapshot};
    SessionStore::at_path(session_path.to_path_buf())
        .save(&SessionSnapshot::new(vec![SavedWindow {
            vertical_tabs: true,
            vertical_rail_collapsed: true,
            active_tab_index: 0,
            groups: Vec::new(),
            tabs: vec![SavedTab {
                target: SavedTabTarget::LocalShell {
                    shell_id: shell_id.to_string(),
                    cwd: None,
                },
                custom_title: Some(title.to_string()),
                color: None,
                group_index: None,
                sftp_open: false,
            }],
        }]))
        .expect("seed stale session snapshot");
}

#[test]
fn offscreen_settings_restore_session_toggle_persists_and_clears_saved_session() {
    use crate::profile::ProfileStore;
    use crate::settings::{SavedTab, SavedTabTarget, SavedWindow, SessionSnapshot};

    let dir = ScopedTempDir::new("toggle_clear");
    let settings_path = dir.path.join("settings.toml");
    let session_path = dir.path.join("session.toml");
    let profiles_path = dir.path.join("profiles.toml");

    let mut app = TermcApp::new_with_test_stores(
        SettingsStore::load_from(settings_path.clone()),
        SessionStore::at_path(session_path.clone()),
        ProfileStore::load(profiles_path),
    );
    app.window.initialized = true;
    let (b1, _, _) = TrackingBackend::new();
    app.window.tabs.add_tab(
        app.services.default_shell.clone(),
        TerminalState::new("Local".to_string(), GridSize::new(80, 24), b1),
    );

    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app);

    // Open Settings -> Appearance.
    ctx.input.push_shortcut(Shortcut::command(','));
    ctx.frame(&mut target, &mut app);
    assert!(app.window.overlays.settings.open);
    assert!(
        !app.services
            .settings_store
            .settings()
            .restore_previous_session
    );

    // Toggle Restore previous session ON.
    let switch_rect = app
        .window
        .overlays
        .settings
        .content_rects
        .restore_session_switch
        .expect("restore session switch rect");
    click_rect(&mut ctx, &mut target, &mut app, switch_rect);
    assert!(
        app.services
            .settings_store
            .settings()
            .restore_previous_session
    );
    let reloaded_on = SettingsStore::load_from(settings_path.clone());
    assert!(reloaded_on.settings().restore_previous_session);

    // Seed a saved session file on disk.
    let seeded = SessionSnapshot::new(vec![SavedWindow {
        vertical_tabs: true,
        vertical_rail_collapsed: false,
        active_tab_index: 0,
        groups: Vec::new(),
        tabs: vec![SavedTab {
            target: SavedTabTarget::LocalShell {
                shell_id: app.services.default_shell.id.clone(),
                cwd: None,
            },
            custom_title: Some("Seeded".to_string()),
            color: None,
            group_index: None,
            sftp_open: false,
        }],
    }]);
    app.services
        .session_store
        .save(&seeded)
        .expect("seed session.toml");
    assert!(session_path.exists());

    // Toggle Restore previous session OFF -> saves settings.toml AND removes session.toml.
    let switch_rect = app
        .window
        .overlays
        .settings
        .content_rects
        .restore_session_switch
        .expect("restore session switch rect");
    click_rect(&mut ctx, &mut target, &mut app, switch_rect);
    assert!(
        !app.services
            .settings_store
            .settings()
            .restore_previous_session
    );
    assert!(
        !session_path.exists(),
        "toggling restore OFF must remove saved session.toml"
    );
    let reloaded_off = SettingsStore::load_from(settings_path);
    assert!(!reloaded_off.settings().restore_previous_session);

    // Closing the window while OFF must not recreate session.toml.
    assert!(app.close_requested(Window::MAIN));
    drop(app);
    assert!(!session_path.exists());
}

#[test]
fn offscreen_session_save_before_close_and_restore_preserves_tabs_groups_and_layout() {
    use crate::profile::ProfileStore;
    use crate::tabs::{SessionTarget, TabColor};

    let dir = ScopedTempDir::new("save_restore");
    let settings_path = dir.path.join("settings.toml");
    let session_path = dir.path.join("session.toml");
    let profiles_path = dir.path.join("profiles.toml");

    let mut settings_store = SettingsStore::load_from(settings_path.clone());
    settings_store
        .update(|s| s.restore_previous_session = true)
        .expect("enable session restore");

    let mut profile_store = ProfileStore::load(profiles_path.clone());
    let ssh_profile = make_test_ssh_profile("prod-ssh", "10.20.30.40");
    profile_store.upsert(ssh_profile.clone());
    profile_store.save().expect("save profiles");

    let mut app = TermcApp::new_with_test_stores(
        settings_store,
        SessionStore::at_path(session_path.clone()),
        profile_store,
    );
    app.window.initialized = true;

    let default_shell = app.services.default_shell.clone();
    let alt_shell = app
        .services
        .available_shells
        .get(1)
        .cloned()
        .unwrap_or_else(|| default_shell.clone());

    let mut default_shell_with_cwd = default_shell.clone();
    default_shell_with_cwd.cwd = Some(dir.path.clone());
    let (b0, _, _) = TrackingBackend::new();
    let t0 = app.window.tabs.add_tab(
        default_shell_with_cwd,
        TerminalState::new("Local 0".to_string(), GridSize::new(80, 24), b0),
    );
    app.window
        .tabs
        .set_tab_title(t0, Some("Shell Alpha".to_string()));
    app.window.tabs.set_tab_color(t0, Some(TabColor::Cyan));

    let (b1, _, _) = TrackingBackend::new();
    let t1 = app.window.tabs.add_tab(
        alt_shell.clone(),
        TerminalState::new("Local 1".to_string(), GridSize::new(80, 24), b1),
    );
    app.window
        .tabs
        .set_tab_title(t1, Some("Shell Beta".to_string()));
    app.window.tabs.set_tab_color(t1, Some(TabColor::Green));

    let (b2, _, _) = TrackingBackend::new();
    let t2 = app.window.tabs.add_ssh_tab(
        ssh_profile.clone(),
        TerminalState::new("Prod SSH".to_string(), GridSize::new(80, 24), b2),
    );
    app.window
        .tabs
        .set_tab_title(t2, Some("Prod Box".to_string()));
    app.window.tabs.set_tab_color(t2, Some(TabColor::Red));
    assert!(app.window.tabs.set_tab_sftp_open(t2, true));

    let (b3, _, _) = TrackingBackend::new();
    let t3 = app.window.tabs.add_tab(
        default_shell.clone(),
        TerminalState::new("Local 3".to_string(), GridSize::new(80, 24), b3),
    );
    app.window.tabs.set_tab_title(t3, Some("Logs".to_string()));
    app.window.tabs.set_tab_color(t3, Some(TabColor::Purple));

    let g_ops = app
        .window
        .tabs
        .create_group_with_tab(t0, "Ops", Some(TabColor::Blue))
        .expect("create Ops group");
    assert!(app.window.tabs.add_tab_to_group(t2, g_ops));
    assert!(app.window.tabs.set_group_collapsed(g_ops, true));

    let g_dev = app
        .window
        .tabs
        .create_group_with_tab(t1, "Dev", Some(TabColor::Orange))
        .expect("create Dev group");
    assert!(app.window.tabs.add_tab_to_group(t3, g_dev));
    assert!(app.window.tabs.set_group_collapsed(g_dev, false));

    // Capture expected tab order & active index (select t2, which is inside collapsed Ops).
    assert!(app.window.tabs.select_tab(t2));
    let expected_active_idx = app.window.tabs.active_index();
    app.window.vertical_tabs = true;
    app.window.vertical_rail_collapsed = true;

    // Close via window X path, then drop TermcApp (must not overwrite with empty).
    assert!(app.close_requested(Window::MAIN));
    drop(app);
    assert!(session_path.exists());

    // Restore into a brand-new TermcApp from disk.
    let mut restored = TermcApp::new_with_test_stores(
        SettingsStore::load_from(settings_path),
        SessionStore::at_path(session_path),
        ProfileStore::load(profiles_path),
    );
    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut restored);

    assert!(restored.window.vertical_tabs);
    assert!(restored.window.vertical_rail_collapsed);
    assert_eq!(restored.window.tabs.len(), 4);
    assert_eq!(restored.window.tabs.active_index(), expected_active_idx);

    let tabs = restored.window.tabs.tabs();
    assert_eq!(tabs[0].custom_title.as_deref(), Some("Shell Alpha"));
    assert_eq!(tabs[0].color, Some(TabColor::Cyan));
    assert!(!tabs[0].sftp_open);
    assert!(matches!(
        &restored.window.tabs.pane(tabs[0].active_pane).unwrap().target,
        SessionTarget::Local(s) if s.id == default_shell.id && s.cwd.as_deref() == Some(dir.path.as_path())
    ));

    assert_eq!(tabs[1].custom_title.as_deref(), Some("Prod Box"));
    assert_eq!(tabs[1].color, Some(TabColor::Red));
    assert!(restored.window.tabs.tab_sftp_open(tabs[1].id));
    assert!(matches!(
        &restored.window.tabs.pane(tabs[1].active_pane).unwrap().target,
        SessionTarget::Ssh(p) if p.id == ssh_profile.id
    ));

    assert_eq!(tabs[2].custom_title.as_deref(), Some("Shell Beta"));
    assert_eq!(tabs[2].color, Some(TabColor::Green));
    assert!(matches!(
        &restored.window.tabs.pane(tabs[2].active_pane).unwrap().target,
        SessionTarget::Local(s) if s.id == alt_shell.id
    ));

    assert_eq!(tabs[3].custom_title.as_deref(), Some("Logs"));
    assert_eq!(tabs[3].color, Some(TabColor::Purple));
    assert!(matches!(
        &restored.window.tabs.pane(tabs[3].active_pane).unwrap().target,
        SessionTarget::Local(s) if s.id == default_shell.id
    ));

    let groups = restored.window.tabs.groups();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].name, "Ops");
    assert_eq!(groups[0].color, TabColor::Blue);
    assert!(groups[0].collapsed);
    assert_eq!(groups[1].name, "Dev");
    assert_eq!(groups[1].color, TabColor::Orange);
    assert!(!groups[1].collapsed);

    assert_eq!(tabs[0].group_id, Some(groups[0].id));
    assert_eq!(tabs[1].group_id, Some(groups[0].id));
    assert_eq!(tabs[2].group_id, Some(groups[1].id));
    assert_eq!(tabs[3].group_id, Some(groups[1].id));

    restored.window.tabs.close_all();
}

#[test]
fn offscreen_session_last_tab_ctrl_shift_w_clears_and_drop_saves_open_tabs() {
    use crate::profile::ProfileStore;
    use crate::tabs::{SessionTarget, TabColor};

    // Part A: Ctrl+Shift+W on the final tab must NOT preserve the closed tab.
    // It clears any existing session.toml so the next launch opens a clean shell.
    let dir_a = ScopedTempDir::new("ctrl_shift_w");
    let settings_path_a = dir_a.path.join("settings.toml");
    let session_path_a = dir_a.path.join("session.toml");
    let profiles_path_a = dir_a.path.join("profiles.toml");

    let mut settings_a = SettingsStore::load_from(settings_path_a.clone());
    settings_a
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");

    let mut app_a = TermcApp::new_with_test_stores(
        settings_a,
        SessionStore::at_path(session_path_a.clone()),
        ProfileStore::load(profiles_path_a.clone()),
    );
    app_a.window.initialized = true;
    app_a.window.vertical_tabs = true;
    seed_stale_session_snapshot(
        &session_path_a,
        &app_a.services.default_shell.id,
        "Stale Before Close",
    );
    assert!(session_path_a.exists());
    let (b1, _, _) = TrackingBackend::new();
    let tab_id = app_a.window.tabs.add_tab(
        app_a.services.default_shell.clone(),
        TerminalState::new("Last".to_string(), GridSize::new(80, 24), b1),
    );
    app_a
        .window
        .tabs
        .set_tab_title(tab_id, Some("Final Tab".to_string()));
    app_a
        .window
        .tabs
        .set_tab_color(tab_id, Some(TabColor::Yellow));

    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.input.push_shortcut(Shortcut::command('w').shift());
    let out_a = ctx.frame(&mut target, &mut app_a);
    assert!(out_a.request_close);
    assert!(app_a.window.tabs.is_empty());
    assert!(app_a.window.explicitly_closed_last_tab);
    assert!(
        !session_path_a.exists(),
        "Ctrl+Shift+W on the final tab must clear session.toml"
    );

    assert!(app_a.close_requested(Window::MAIN));
    assert!(
        !session_path_a.exists(),
        "close_requested must not recreate a snapshot for an explicit last-tab close"
    );
    drop(app_a);
    assert!(
        !session_path_a.exists(),
        "Drop must not recreate a snapshot for an explicit last-tab close"
    );

    let mut restored_a = TermcApp::new_with_test_stores(
        SettingsStore::load_from(settings_path_a),
        SessionStore::at_path(session_path_a),
        ProfileStore::load(profiles_path_a),
    );
    ctx.frame(&mut target, &mut restored_a);
    assert!(!restored_a.window.vertical_tabs);
    assert_eq!(restored_a.window.tabs.len(), 1);
    assert_eq!(restored_a.window.tabs.tabs()[0].custom_title, None);
    assert!(restored_a.window.tabs.groups().is_empty());
    assert!(matches!(
        &restored_a.window.tabs.active_pane().unwrap().target,
        SessionTarget::Local(shell) if shell.id == restored_a.services.default_shell.id
    ));
    restored_a.window.tabs.close_all();

    // Part B: Direct Drop while tabs are still open persists session.toml.
    let dir_b = ScopedTempDir::new("drop_save");
    let settings_path_b = dir_b.path.join("settings.toml");
    let session_path_b = dir_b.path.join("session.toml");
    let profiles_path_b = dir_b.path.join("profiles.toml");

    let mut settings_b = SettingsStore::load_from(settings_path_b);
    settings_b
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");

    {
        let mut app_b = TermcApp::new_with_test_stores(
            settings_b,
            SessionStore::at_path(session_path_b.clone()),
            ProfileStore::load(profiles_path_b),
        );
        app_b.window.initialized = true;
        let (b2, _, _) = TrackingBackend::new();
        let t = app_b.window.tabs.add_tab(
            app_b.services.default_shell.clone(),
            TerminalState::new("Drop".to_string(), GridSize::new(80, 24), b2),
        );
        app_b
            .window
            .tabs
            .set_tab_title(t, Some("Saved On Drop".to_string()));
        app_b.window.vertical_rail_collapsed = true;
    }

    let loaded_b = SessionStore::at_path(session_path_b)
        .load()
        .expect("session saved in Drop");
    assert_eq!(loaded_b.windows.len(), 1);
    assert!(loaded_b.windows[0].vertical_rail_collapsed);
    assert_eq!(
        loaded_b.windows[0].tabs[0].custom_title.as_deref(),
        Some("Saved On Drop")
    );
}

#[test]
fn offscreen_session_multi_window_save_restore_and_non_final_close_preserves_remaining() {
    use crate::profile::ProfileStore;
    use crate::tabs::TabColor;

    let dir = ScopedTempDir::new("multi_window");
    let settings_path = dir.path.join("settings.toml");
    let session_path = dir.path.join("session.toml");
    let profiles_path = dir.path.join("profiles.toml");

    let mut settings_store = SettingsStore::load_from(settings_path.clone());
    settings_store
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");

    let mut app = TermcApp::new_with_test_stores(
        settings_store,
        SessionStore::at_path(session_path.clone()),
        ProfileStore::load(profiles_path.clone()),
    );
    app.window.initialized = true;
    app.window.vertical_tabs = true;
    let (b1, _, _) = TrackingBackend::new();
    let t1 = app.window.tabs.add_tab(
        app.services.default_shell.clone(),
        TerminalState::new("W1".to_string(), GridSize::new(80, 24), b1),
    );
    app.window
        .tabs
        .set_tab_title(t1, Some("Win1 Primary".to_string()));
    app.window
        .tabs
        .create_group_with_tab(t1, "W1Grp", Some(TabColor::Green));

    let win2_key = Window::named(("termc-window", 2u64));
    let mut state2 = WindowState::new(2, app.services.settings_store.settings());
    state2.initialized = true;
    state2.vertical_tabs = false;
    let (b2, _, _) = TrackingBackend::new();
    let t2 = state2.tabs.add_tab(
        app.services.default_shell.clone(),
        TerminalState::new("W2".to_string(), GridSize::new(80, 24), b2),
    );
    state2
        .tabs
        .set_tab_title(t2, Some("Win2 Secondary".to_string()));
    state2
        .tabs
        .create_group_with_tab(t2, "W2Grp", Some(TabColor::Pink));
    app.inactive_windows.insert(win2_key, state2);
    app.next_window_id = 3;

    // Drop saves both windows in window_number order.
    drop(app);
    let saved = SessionStore::at_path(session_path.clone())
        .load()
        .expect("saved multi-window snapshot");
    assert_eq!(saved.windows.len(), 2);
    assert_eq!(
        saved.windows[0].tabs[0].custom_title.as_deref(),
        Some("Win1 Primary")
    );
    assert_eq!(
        saved.windows[1].tabs[0].custom_title.as_deref(),
        Some("Win2 Secondary")
    );

    // Restore into a fresh TermcApp: MAIN restores window 1 and opens window 2.
    let mut restored = TermcApp::new_with_test_stores(
        SettingsStore::load_from(settings_path),
        SessionStore::at_path(session_path.clone()),
        ProfileStore::load(profiles_path),
    );
    let mut target_main = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen main");
    let mut ctx_main = Context::new(Theme::dark());
    let out = ctx_main.frame(&mut target_main, &mut restored);
    assert_eq!(out.open_windows.len(), 1);
    let (opened_win2, _) = out.open_windows[0].clone();

    assert!(restored.window.vertical_tabs);
    assert_eq!(restored.window.tabs.len(), 1);
    assert_eq!(
        restored.window.tabs.tabs()[0].custom_title.as_deref(),
        Some("Win1 Primary")
    );
    assert_eq!(restored.window.tabs.groups()[0].name, "W1Grp");

    // Render the opened secondary window to verify its restored tabs & group.
    let mut target_win2 = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen win2");
    let mut ctx_win2 = Context::new(Theme::dark());
    ctx_win2.set_windows(opened_win2, &[Window::MAIN, opened_win2]);
    ctx_win2.frame(&mut target_win2, &mut restored);
    assert_eq!(restored.active_window, opened_win2);
    assert!(!restored.window.vertical_tabs);
    assert_eq!(restored.window.tabs.len(), 1);
    assert_eq!(
        restored.window.tabs.tabs()[0].custom_title.as_deref(),
        Some("Win2 Secondary")
    );
    assert_eq!(restored.window.tabs.groups()[0].name, "W2Grp");
    assert_eq!(restored.window.tabs.groups()[0].color, TabColor::Pink);

    // Close win2 while MAIN remains open -> snapshot must NOT be empty; must retain MAIN.
    assert!(restored.close_requested(opened_win2));
    let after_non_final = SessionStore::at_path(session_path)
        .load()
        .expect("session snapshot must stay non-empty after non-final close");
    assert_eq!(after_non_final.windows.len(), 1);
    assert_eq!(
        after_non_final.windows[0].tabs[0].custom_title.as_deref(),
        Some("Win1 Primary")
    );

    restored.close_all_windows();
}

#[test]
fn offscreen_session_restore_skips_deleted_ssh_profiles_and_falls_back_to_default_shell() {
    use crate::profile::ProfileStore;
    use crate::settings::{SavedTab, SavedTabTarget, SavedWindow, SessionSnapshot};
    use crate::tabs::SessionTarget;

    // Case A: deleted SSH profile skipped, unknown shell_id falls back to default_shell.
    let dir_a = ScopedTempDir::new("deleted_plus_unknown");
    let settings_path_a = dir_a.path.join("settings.toml");
    let session_path_a = dir_a.path.join("session.toml");
    let profiles_path_a = dir_a.path.join("profiles.toml");

    let mut settings_a = SettingsStore::load_from(settings_path_a.clone());
    settings_a
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");
    let session_a = SessionStore::at_path(session_path_a.clone());
    session_a
        .save(&SessionSnapshot::new(vec![SavedWindow {
            vertical_tabs: true,
            vertical_rail_collapsed: false,
            active_tab_index: 1,
            groups: Vec::new(),
            tabs: vec![
                SavedTab {
                    target: SavedTabTarget::SshProfile {
                        profile_id: "deleted-profile".to_string(),
                    },
                    custom_title: Some("Gone".to_string()),
                    color: None,
                    group_index: None,
                    sftp_open: true,
                },
                SavedTab {
                    target: SavedTabTarget::LocalShell {
                        shell_id: "nonexistent-shell".to_string(),
                        cwd: None,
                    },
                    custom_title: Some("Fallback Local".to_string()),
                    color: None,
                    group_index: None,
                    sftp_open: false,
                },
            ],
        }]))
        .expect("save snapshot");

    let mut app_a = TermcApp::new_with_test_stores(
        SettingsStore::load_from(settings_path_a),
        SessionStore::at_path(session_path_a),
        ProfileStore::load(profiles_path_a),
    );
    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app_a);

    assert!(app_a.window.vertical_tabs);
    assert_eq!(app_a.window.tabs.len(), 1);
    assert_eq!(
        app_a.window.tabs.tabs()[0].custom_title.as_deref(),
        Some("Fallback Local")
    );
    assert!(matches!(
        &app_a.window.tabs.active_pane().unwrap().target,
        SessionTarget::Local(s) if s.id == app_a.services.default_shell.id
    ));
    app_a.window.tabs.close_all();

    // Case B: ONLY deleted SSH profiles -> falls back to 1 default local shell tab with default layout.
    let dir_b = ScopedTempDir::new("all_deleted");
    let settings_path_b = dir_b.path.join("settings.toml");
    let session_path_b = dir_b.path.join("session.toml");
    let profiles_path_b = dir_b.path.join("profiles.toml");

    let mut settings_b = SettingsStore::load_from(settings_path_b.clone());
    settings_b
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");
    let session_b = SessionStore::at_path(session_path_b.clone());
    session_b
        .save(&SessionSnapshot::new(vec![SavedWindow {
            vertical_tabs: true,
            vertical_rail_collapsed: true,
            active_tab_index: 0,
            groups: Vec::new(),
            tabs: vec![SavedTab {
                target: SavedTabTarget::SshProfile {
                    profile_id: "also-deleted".to_string(),
                },
                custom_title: Some("Gone".to_string()),
                color: None,
                group_index: None,
                sftp_open: false,
            }],
        }]))
        .expect("save snapshot");

    let mut app_b = TermcApp::new_with_test_stores(
        SettingsStore::load_from(settings_path_b),
        SessionStore::at_path(session_path_b),
        ProfileStore::load(profiles_path_b),
    );
    ctx.frame(&mut target, &mut app_b);

    assert!(!app_b.window.vertical_tabs);
    assert!(!app_b.window.vertical_rail_collapsed);
    assert_eq!(app_b.window.tabs.len(), 1);
    assert_eq!(app_b.window.tabs.tabs()[0].custom_title, None);
    assert!(matches!(
        &app_b.window.tabs.active_pane().unwrap().target,
        SessionTarget::Local(s) if s.id == app_b.services.default_shell.id
    ));
    app_b.window.tabs.close_all();
}

#[test]
fn offscreen_session_titlebar_close_saves_and_last_tab_in_group_clears() {
    use crate::profile::ProfileStore;
    use crate::tabs::{SessionTarget, TabColor};

    // Part A: Clicking the titlebar Close (X) button on the final window saves
    // session.toml BEFORE tabs are cleared, and close_requested + Drop preserve it.
    let dir_a = ScopedTempDir::new("titlebar_close_btn");
    let settings_path_a = dir_a.path.join("settings.toml");
    let session_path_a = dir_a.path.join("session.toml");
    let profiles_path_a = dir_a.path.join("profiles.toml");

    let mut settings_a = SettingsStore::load_from(settings_path_a.clone());
    settings_a
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");

    let mut app_a = TermcApp::new_with_test_stores(
        settings_a,
        SessionStore::at_path(session_path_a.clone()),
        ProfileStore::load(profiles_path_a.clone()),
    );
    app_a.window.initialized = true;
    let (b0, _, _) = TrackingBackend::new();
    let t0 = app_a.window.tabs.add_tab(
        app_a.services.default_shell(),
        TerminalState::new("Tab 0".to_string(), GridSize::new(80, 24), b0),
    );
    app_a
        .window
        .tabs
        .set_tab_title(t0, Some("API Server".to_string()));
    let (b1, _, _) = TrackingBackend::new();
    let t1 = app_a.window.tabs.add_tab(
        app_a.services.default_shell(),
        TerminalState::new("Tab 1".to_string(), GridSize::new(80, 24), b1),
    );
    app_a
        .window
        .tabs
        .set_tab_title(t1, Some("Worker".to_string()));
    let g = app_a
        .window
        .tabs
        .create_group_with_tab(t0, "Backend", Some(TabColor::Cyan))
        .expect("create group");
    assert!(app_a.window.tabs.add_tab_to_group(t1, g));

    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app_a);

    let close_btn = app_a.window.titlebar_close_button_rect;
    assert!(close_btn.w > 0.0 && close_btn.h > 0.0);
    let center = (
        close_btn.x + close_btn.w * 0.5,
        close_btn.y + close_btn.h * 0.5,
    );
    ctx.input.pointer = Some(center);
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut target, &mut app_a);
    ctx.input.pressed = false;
    ctx.input.released = true;
    ctx.input.down = false;
    let out = ctx.frame(&mut target, &mut app_a);
    ctx.input.released = false;
    assert!(out.request_close, "clicking titlebar X must request close");
    assert!(
        session_path_a.exists(),
        "titlebar X click on final window must persist session.toml immediately"
    );

    // Simulate cpui close_requested + Drop: must NOT overwrite session.toml with empty.
    assert!(app_a.close_requested(Window::MAIN));
    drop(app_a);

    let loaded_a = SessionStore::at_path(session_path_a.clone())
        .load()
        .expect("session.toml preserved after titlebar X + close_requested + Drop");
    assert_eq!(loaded_a.windows.len(), 1);
    assert_eq!(loaded_a.windows[0].tabs.len(), 2);
    assert_eq!(loaded_a.windows[0].groups.len(), 1);
    assert_eq!(loaded_a.windows[0].groups[0].name, "Backend");
    assert_eq!(loaded_a.windows[0].groups[0].color, TabColor::Cyan);
    assert_eq!(
        loaded_a.windows[0].tabs[0].custom_title.as_deref(),
        Some("API Server")
    );
    assert_eq!(
        loaded_a.windows[0].tabs[1].custom_title.as_deref(),
        Some("Worker")
    );

    // Part B: Explicitly closing the final tab (inside a group) via Ctrl+Shift+W
    // clears session.toml instead of resurrecting the closed grouped tab.
    let dir_b = ScopedTempDir::new("ctrl_shift_w_group");
    let settings_path_b = dir_b.path.join("settings.toml");
    let session_path_b = dir_b.path.join("session.toml");
    let profiles_path_b = dir_b.path.join("profiles.toml");

    let mut settings_b = SettingsStore::load_from(settings_path_b.clone());
    settings_b
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");

    let mut app_b = TermcApp::new_with_test_stores(
        settings_b,
        SessionStore::at_path(session_path_b.clone()),
        ProfileStore::load(profiles_path_b.clone()),
    );
    app_b.window.initialized = true;
    seed_stale_session_snapshot(
        &session_path_b,
        &app_b.services.default_shell.id,
        "Stale Group Snapshot",
    );
    assert!(session_path_b.exists());
    let (b2, _, _) = TrackingBackend::new();
    let last_tab = app_b.window.tabs.add_tab(
        app_b.services.default_shell(),
        TerminalState::new("Solo".to_string(), GridSize::new(80, 24), b2),
    );
    app_b
        .window
        .tabs
        .set_tab_title(last_tab, Some("Grouped Last".to_string()));
    app_b
        .window
        .tabs
        .create_group_with_tab(last_tab, "SoloOps", Some(TabColor::Purple));

    ctx.input.pointer = None;
    ctx.input.push_shortcut(Shortcut::command('w').shift());
    let out_b = ctx.frame(&mut target, &mut app_b);
    assert!(app_b.window.tabs.is_empty());
    assert!(out_b.request_close);
    assert!(
        !session_path_b.exists(),
        "Ctrl+Shift+W on the last grouped tab must clear session.toml"
    );
    assert!(app_b.close_requested(Window::MAIN));
    assert!(!session_path_b.exists());
    drop(app_b);
    assert!(!session_path_b.exists());

    // Next launch opens one fresh default local shell with default layout.
    let mut restored_b = TermcApp::new_with_test_stores(
        SettingsStore::load_from(settings_path_b),
        SessionStore::at_path(session_path_b),
        ProfileStore::load(profiles_path_b),
    );
    ctx.frame(&mut target, &mut restored_b);
    assert!(!restored_b.window.vertical_tabs);
    assert_eq!(restored_b.window.tabs.len(), 1);
    assert_eq!(restored_b.window.tabs.tabs()[0].custom_title, None);
    assert!(restored_b.window.tabs.groups().is_empty());
    assert!(matches!(
        &restored_b.window.tabs.active_pane().unwrap().target,
        SessionTarget::Local(shell) if shell.id == restored_b.services.default_shell.id
    ));
    restored_b.window.tabs.close_all();
}

#[test]
fn offscreen_session_explicit_window_close_paths_save_open_tabs() {
    use crate::profile::ProfileStore;
    use crate::tabs::TabColor;

    // Part A: OS close_requested on the final window while tabs remain open
    // saves the full session snapshot (tabs, groups, layout).
    let dir_a = ScopedTempDir::new("os_close_requested_save");
    let settings_path_a = dir_a.path.join("settings.toml");
    let session_path_a = dir_a.path.join("session.toml");
    let profiles_path_a = dir_a.path.join("profiles.toml");

    let mut settings_a = SettingsStore::load_from(settings_path_a.clone());
    settings_a
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");

    let mut app_a = TermcApp::new_with_test_stores(
        settings_a,
        SessionStore::at_path(session_path_a.clone()),
        ProfileStore::load(profiles_path_a.clone()),
    );
    app_a.window.initialized = true;
    app_a.window.vertical_tabs = true;
    let (b0, _, _) = TrackingBackend::new();
    let t0 = app_a.window.tabs.add_tab(
        app_a.services.default_shell(),
        TerminalState::new("OS 0".to_string(), GridSize::new(80, 24), b0),
    );
    app_a
        .window
        .tabs
        .set_tab_title(t0, Some("OS Tab 0".to_string()));
    let (b1, _, _) = TrackingBackend::new();
    let t1 = app_a.window.tabs.add_tab(
        app_a.services.default_shell(),
        TerminalState::new("OS 1".to_string(), GridSize::new(80, 24), b1),
    );
    app_a
        .window
        .tabs
        .set_tab_title(t1, Some("OS Tab 1".to_string()));
    let g = app_a
        .window
        .tabs
        .create_group_with_tab(t0, "KeepGroup", Some(TabColor::Cyan))
        .expect("create group");
    assert!(app_a.window.tabs.add_tab_to_group(t1, g));

    assert!(app_a.close_requested(Window::MAIN));
    let saved_a = SessionStore::at_path(session_path_a.clone())
        .load()
        .expect("OS close_requested while tabs remain open must save session.toml");
    assert_eq!(saved_a.windows.len(), 1);
    assert!(saved_a.windows[0].vertical_tabs);
    assert_eq!(saved_a.windows[0].tabs.len(), 2);
    assert_eq!(saved_a.windows[0].groups.len(), 1);
    assert_eq!(saved_a.windows[0].groups[0].name, "KeepGroup");
    assert_eq!(saved_a.windows[0].groups[0].color, TabColor::Cyan);
    assert_eq!(
        saved_a.windows[0].tabs[0].custom_title.as_deref(),
        Some("OS Tab 0")
    );
    assert_eq!(
        saved_a.windows[0].tabs[1].custom_title.as_deref(),
        Some("OS Tab 1")
    );
    drop(app_a);
    let persisted_a = SessionStore::at_path(session_path_a)
        .load()
        .expect("snapshot preserved after OS close_requested + Drop");
    assert_eq!(persisted_a.windows[0].tabs.len(), 2);

    // Part B: RequestClose (titlebar X) on the final window while tabs remain
    // open saves the snapshot before closing and close_requested/Drop keep it.
    let dir_b = ScopedTempDir::new("request_close_save");
    let settings_path_b = dir_b.path.join("settings.toml");
    let session_path_b = dir_b.path.join("session.toml");
    let profiles_path_b = dir_b.path.join("profiles.toml");

    let mut settings_b = SettingsStore::load_from(settings_path_b.clone());
    settings_b
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");

    let mut app_b = TermcApp::new_with_test_stores(
        settings_b,
        SessionStore::at_path(session_path_b.clone()),
        ProfileStore::load(profiles_path_b),
    );
    app_b.window.initialized = true;
    let (b2, _, _) = TrackingBackend::new();
    let tab = app_b.window.tabs.add_tab(
        app_b.services.default_shell(),
        TerminalState::new("RC".to_string(), GridSize::new(80, 24), b2),
    );
    app_b
        .window
        .tabs
        .set_tab_title(tab, Some("RequestClose Tab".to_string()));

    let mut target_b = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx_b = Context::new(Theme::dark());
    ctx_b.frame(&mut target_b, &mut app_b);
    let close_btn = app_b.window.titlebar_close_button_rect;
    assert!(close_btn.w > 0.0 && close_btn.h > 0.0);
    let center = (
        close_btn.x + close_btn.w * 0.5,
        close_btn.y + close_btn.h * 0.5,
    );
    ctx_b.input.pointer = Some(center);
    ctx_b.input.pressed = true;
    ctx_b.input.down = true;
    ctx_b.frame(&mut target_b, &mut app_b);
    ctx_b.input.pressed = false;
    ctx_b.input.released = true;
    ctx_b.input.down = false;
    let out_b = ctx_b.frame(&mut target_b, &mut app_b);
    ctx_b.input.released = false;
    assert!(
        out_b.request_close,
        "clicking titlebar X on the final window must request close"
    );
    assert_eq!(app_b.window.tabs.len(), 1);
    assert!(
        session_path_b.exists(),
        "RequestClose with open tabs must persist session.toml immediately"
    );
    let saved_b = SessionStore::at_path(session_path_b.clone())
        .load()
        .expect("snapshot saved by RequestClose");
    assert_eq!(saved_b.windows.len(), 1);
    assert_eq!(
        saved_b.windows[0].tabs[0].custom_title.as_deref(),
        Some("RequestClose Tab")
    );

    assert!(app_b.close_requested(Window::MAIN));
    drop(app_b);
    let persisted_b = SessionStore::at_path(session_path_b)
        .load()
        .expect("snapshot preserved after RequestClose + close_requested + Drop");
    assert_eq!(
        persisted_b.windows[0].tabs[0].custom_title.as_deref(),
        Some("RequestClose Tab")
    );
}

#[test]
fn offscreen_session_last_tab_close_button_click_clears_and_next_launch_is_clean() {
    use crate::profile::ProfileStore;
    use crate::tabs::{SessionTarget, TabColor};

    let dir = ScopedTempDir::new("tab_x_close_clear");
    let settings_path = dir.path.join("settings.toml");
    let session_path = dir.path.join("session.toml");
    let profiles_path = dir.path.join("profiles.toml");

    let mut settings_store = SettingsStore::load_from(settings_path.clone());
    settings_store
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");

    let mut app = TermcApp::new_with_test_stores(
        settings_store,
        SessionStore::at_path(session_path.clone()),
        ProfileStore::load(profiles_path.clone()),
    );
    app.window.initialized = true;
    seed_stale_session_snapshot(
        &session_path,
        &app.services.default_shell.id,
        "Stale Before CloseTab",
    );
    assert!(session_path.exists());

    let (b, _, _) = TrackingBackend::new();
    let tab_id = app.window.tabs.add_tab(
        app.services.default_shell.clone(),
        TerminalState::new("Closable".to_string(), GridSize::new(80, 24), b),
    );
    app.window
        .tabs
        .set_tab_title(tab_id, Some("Close Me".to_string()));
    app.window.tabs.set_tab_color(tab_id, Some(TabColor::Red));

    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app);
    let pill_rect = app
        .window
        .tab_strip_rects
        .iter()
        .find(|(id, _)| *id == tab_id)
        .map(|(_, r)| *r)
        .expect("tab pill rect");
    // Close canvas is the rightmost 18px child with 6px right padding.
    let close_pt = (
        pill_rect.x + pill_rect.w - 6.0 - 9.0,
        pill_rect.y + pill_rect.h * 0.5,
    );
    ctx.input.pointer = Some(close_pt);
    ctx.frame(&mut target, &mut app);
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut target, &mut app);
    ctx.input.pressed = false;
    ctx.input.released = true;
    ctx.input.down = false;
    let out = ctx.frame(&mut target, &mut app);
    ctx.input.released = false;
    assert!(
        out.request_close,
        "clicking the tab X on the final tab must request closing the emptied window"
    );
    assert!(
        app.window.tabs.is_empty(),
        "tab X click (CloseTab) must close the final tab"
    );
    assert!(
        !session_path.exists(),
        "explicit CloseTab on the final window must clear existing session.toml"
    );
    assert!(app.close_requested(Window::MAIN));
    assert!(!session_path.exists());
    drop(app);
    assert!(!session_path.exists());

    // Next launch cleanly opens one fresh default local shell, not the stale snapshot.
    let mut restored = TermcApp::new_with_test_stores(
        SettingsStore::load_from(settings_path),
        SessionStore::at_path(session_path),
        ProfileStore::load(profiles_path),
    );
    let mut restored_target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut restored_ctx = Context::new(Theme::dark());
    restored_ctx.frame(&mut restored_target, &mut restored);
    assert!(!restored.window.vertical_tabs);
    assert_eq!(restored.window.tabs.len(), 1);
    assert_eq!(restored.window.tabs.tabs()[0].custom_title, None);
    assert!(restored.window.tabs.groups().is_empty());
    assert!(matches!(
        &restored.window.tabs.active_pane().unwrap().target,
        SessionTarget::Local(shell) if shell.id == restored.services.default_shell.id
    ));
    restored.window.tabs.close_all();
}

#[test]
fn offscreen_session_close_group_on_final_tabs_clears_and_next_launch_is_clean() {
    use crate::profile::ProfileStore;
    use crate::tabs::{SessionTarget, TabColor};

    let dir = ScopedTempDir::new("close_group_clear");
    let settings_path = dir.path.join("settings.toml");
    let session_path = dir.path.join("session.toml");
    let profiles_path = dir.path.join("profiles.toml");

    let mut settings_store = SettingsStore::load_from(settings_path.clone());
    settings_store
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");

    let mut app = TermcApp::new_with_test_stores(
        settings_store,
        SessionStore::at_path(session_path.clone()),
        ProfileStore::load(profiles_path.clone()),
    );
    app.window.initialized = true;
    seed_stale_session_snapshot(
        &session_path,
        &app.services.default_shell.id,
        "Stale Before Close Group",
    );
    assert!(session_path.exists());

    let (b, _, _) = TrackingBackend::new();
    let last_tab = app.window.tabs.add_tab(
        app.services.default_shell(),
        TerminalState::new("Grouped Solo".to_string(), GridSize::new(80, 24), b),
    );
    app.window
        .tabs
        .set_tab_title(last_tab, Some("Grouped Last".to_string()));
    let group_id = app
        .window
        .tabs
        .create_group_with_tab(last_tab, "SoloOps", Some(TabColor::Purple))
        .expect("create group");

    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app);

    let header_rect = app
        .window
        .group_header_rects
        .iter()
        .find(|(id, _)| *id == group_id)
        .map(|(_, r)| *r)
        .expect("horizontal group header rect");
    let menu_anchor = (
        header_rect.x + header_rect.w * 0.5,
        header_rect.y + header_rect.h * 0.5,
    );

    // Right-click the group pill to open its context menu.
    ctx.input.pointer = Some(menu_anchor);
    ctx.input.secondary = true;
    ctx.frame(&mut target, &mut app);
    ctx.input.secondary = false;
    ctx.frame(&mut target, &mut app);

    // "Close Group" is the last item in the group menu:
    // top padding 4 + 5 rows (28px each, including the Color submenu row,
    // Ungroup, and Close Group) + 2 separators (9px each) => center ~148px.
    let close_group_pt = (menu_anchor.0 + 30.0, menu_anchor.1 + 148.0);
    ctx.input.pointer = Some(close_group_pt);
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut target, &mut app);
    ctx.input.pressed = false;
    ctx.input.released = true;
    ctx.input.down = false;
    let out = ctx.frame(&mut target, &mut app);
    ctx.input.released = false;
    assert!(
        app.window.tabs.is_empty(),
        "Close Group on the final group must close the final tab(s); remaining tabs: {}",
        app.window.tabs.len()
    );
    assert!(out.request_close);
    assert!(
        !session_path.exists(),
        "Close Group closing the final window's last tab(s) must clear session.toml"
    );
    assert!(app.window.explicitly_closed_last_tab);
    assert!(app.close_requested(Window::MAIN));
    assert!(!session_path.exists());
    drop(app);
    assert!(!session_path.exists());

    let mut restored = TermcApp::new_with_test_stores(
        SettingsStore::load_from(settings_path),
        SessionStore::at_path(session_path),
        ProfileStore::load(profiles_path),
    );
    let mut restored_target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut restored_ctx = Context::new(Theme::dark());
    restored_ctx.frame(&mut restored_target, &mut restored);
    assert!(!restored.window.vertical_tabs);
    assert_eq!(restored.window.tabs.len(), 1);
    assert_eq!(restored.window.tabs.tabs()[0].custom_title, None);
    assert!(restored.window.tabs.groups().is_empty());
    assert!(matches!(
        &restored.window.tabs.active_pane().unwrap().target,
        SessionTarget::Local(shell) if shell.id == restored.services.default_shell.id
    ));
    restored.window.tabs.close_all();
}

#[test]
fn offscreen_session_non_final_window_last_tab_close_keeps_other_window_tabs() {
    use crate::profile::ProfileStore;
    use crate::tabs::TabColor;

    let dir = ScopedTempDir::new("non_final_tab_close");
    let settings_path = dir.path.join("settings.toml");
    let session_path = dir.path.join("session.toml");
    let profiles_path = dir.path.join("profiles.toml");

    let mut settings_store = SettingsStore::load_from(settings_path.clone());
    settings_store
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");

    let mut app = TermcApp::new_with_test_stores(
        settings_store,
        SessionStore::at_path(session_path.clone()),
        ProfileStore::load(profiles_path),
    );
    app.window.initialized = true;
    app.window.vertical_tabs = true;
    let (b1, _, _) = TrackingBackend::new();
    let t1 = app.window.tabs.add_tab(
        app.services.default_shell.clone(),
        TerminalState::new("W1".to_string(), GridSize::new(80, 24), b1),
    );
    app.window
        .tabs
        .set_tab_title(t1, Some("Win1 Tab".to_string()));
    app.window
        .tabs
        .create_group_with_tab(t1, "Win1 Group", Some(TabColor::Green));

    let win2_key = Window::named(("termc-window", 2u64));
    let mut state2 = WindowState::new(2, app.services.settings_store.settings());
    state2.initialized = true;
    let (b2, _, _) = TrackingBackend::new();
    let t2 = state2.tabs.add_tab(
        app.services.default_shell.clone(),
        TerminalState::new("W2".to_string(), GridSize::new(80, 24), b2),
    );
    state2.tabs.set_tab_title(t2, Some("Win2 Tab".to_string()));
    app.inactive_windows.insert(win2_key, state2);
    app.next_window_id = 3;

    // Seed a previously saved snapshot spanning both windows so we can tell
    // whether closing Window 2's last tab wrongly deletes/clears it.
    let seeded = app
        .capture_session_snapshot()
        .expect("two-window snapshot before close");
    app.services
        .session_store
        .save(&seeded)
        .expect("seed two-window session.toml");
    assert!(session_path.exists());

    // Frame Window 2 so it becomes active, then close its only tab via Ctrl+Shift+W.
    let mut target_win2 = Offscreen::new(1100.0, 700.0, 1.0).expect("win2 offscreen");
    let mut ctx_win2 = Context::new(Theme::dark());
    ctx_win2.set_windows(win2_key, &[Window::MAIN, win2_key]);
    ctx_win2.frame(&mut target_win2, &mut app);
    assert_eq!(app.active_window, win2_key);
    assert_eq!(app.window.tabs.len(), 1);
    ctx_win2.input.push_shortcut(Shortcut::command('w').shift());
    let out_win2 = ctx_win2.frame(&mut target_win2, &mut app);
    assert!(
        out_win2.request_close,
        "closing Window 2's last tab must request closing the emptied window"
    );
    assert!(app.window.tabs.is_empty());
    assert!(app.window.explicitly_closed_last_tab);
    assert!(
        session_path.exists(),
        "closing a non-final window's last tab must not clear the snapshot for remaining windows"
    );
    assert!(
        !app.inactive_windows[&Window::MAIN].explicitly_closed_last_tab,
        "Window 1 must remain a normal window whose tabs are preserved"
    );

    // CPUI close path for Window 2: closes the emptied window, promotes Window 1,
    // and saves a snapshot containing only Window 1 (with its group/layout).
    assert!(app.close_requested(win2_key));
    assert_eq!(app.active_window, Window::MAIN);
    assert_eq!(app.window.tabs.len(), 1);
    assert_eq!(
        app.window.tabs.tabs()[0].custom_title.as_deref(),
        Some("Win1 Tab")
    );
    let after_win2 = SessionStore::at_path(session_path.clone())
        .load()
        .expect("remaining Window 1 snapshot saved after Window 2 closes");
    assert_eq!(after_win2.windows.len(), 1);
    assert_eq!(after_win2.windows[0].tabs.len(), 1);
    assert_eq!(
        after_win2.windows[0].tabs[0].custom_title.as_deref(),
        Some("Win1 Tab")
    );
    assert_eq!(after_win2.windows[0].groups.len(), 1);
    assert_eq!(after_win2.windows[0].groups[0].name, "Win1 Group");

    // Window 1 later closes via titlebar X (RequestClose): its tabs must still be saved.
    let mut target_main = Offscreen::new(1100.0, 700.0, 1.0).expect("main offscreen");
    let mut ctx_main = Context::new(Theme::dark());
    ctx_main.set_windows(Window::MAIN, &[Window::MAIN]);
    ctx_main.frame(&mut target_main, &mut app);
    let close_btn = app.window.titlebar_close_button_rect;
    assert!(close_btn.w > 0.0 && close_btn.h > 0.0);
    let center = (
        close_btn.x + close_btn.w * 0.5,
        close_btn.y + close_btn.h * 0.5,
    );
    ctx_main.input.pointer = Some(center);
    ctx_main.input.pressed = true;
    ctx_main.input.down = true;
    ctx_main.frame(&mut target_main, &mut app);
    ctx_main.input.pressed = false;
    ctx_main.input.released = true;
    ctx_main.input.down = false;
    let out_main = ctx_main.frame(&mut target_main, &mut app);
    ctx_main.input.released = false;
    assert!(
        out_main.request_close,
        "clicking titlebar X on Window 1 must request close"
    );
    assert!(
        session_path.exists(),
        "RequestClose on Window 1 must keep its saved snapshot"
    );
    let after_request_close = SessionStore::at_path(session_path.clone())
        .load()
        .expect("snapshot after Window 1 RequestClose");
    assert_eq!(after_request_close.windows.len(), 1);
    assert_eq!(
        after_request_close.windows[0].tabs[0]
            .custom_title
            .as_deref(),
        Some("Win1 Tab")
    );
    assert!(app.close_requested(Window::MAIN));
    drop(app);

    let final_saved = SessionStore::at_path(session_path.clone())
        .load()
        .expect("Window 1 snapshot preserved after close_requested + Drop");
    assert_eq!(final_saved.windows.len(), 1);
    assert_eq!(final_saved.windows[0].tabs.len(), 1);
    assert_eq!(
        final_saved.windows[0].tabs[0].custom_title.as_deref(),
        Some("Win1 Tab")
    );
    assert_eq!(final_saved.windows[0].groups.len(), 1);
    assert_eq!(final_saved.windows[0].groups[0].name, "Win1 Group");
}

#[test]
fn offscreen_session_window2_teardown_after_window1_request_close_preserves_snapshot() {
    use crate::profile::ProfileStore;

    let dir = ScopedTempDir::new("win2_teardown_order");
    let settings_path = dir.path.join("settings.toml");
    let session_path = dir.path.join("session.toml");
    let profiles_path = dir.path.join("profiles.toml");

    let mut settings_store = SettingsStore::load_from(settings_path);
    settings_store
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");

    let mut app = TermcApp::new_with_test_stores(
        settings_store,
        SessionStore::at_path(session_path.clone()),
        ProfileStore::load(profiles_path),
    );
    app.window.initialized = true;
    let (b1, _, _) = TrackingBackend::new();
    let t1 = app.window.tabs.add_tab(
        app.services.default_shell.clone(),
        TerminalState::new("W1".to_string(), GridSize::new(80, 24), b1),
    );
    app.window
        .tabs
        .set_tab_title(t1, Some("Win1 Saved Tab".to_string()));

    let win2_key = Window::named(("termc-window", 2u64));
    let mut state2 = WindowState::new(2, app.services.settings_store.settings());
    state2.initialized = true;
    let (b2, _, _) = TrackingBackend::new();
    let t2 = state2.tabs.add_tab(
        app.services.default_shell.clone(),
        TerminalState::new("W2".to_string(), GridSize::new(80, 24), b2),
    );
    state2
        .tabs
        .set_tab_title(t2, Some("Win2 Emptying".to_string()));
    app.inactive_windows.insert(win2_key, state2);
    app.next_window_id = 3;

    // Frame Window 2 to activate it, then explicitly close its only tab.
    let mut target_win2 = Offscreen::new(1100.0, 700.0, 1.0).expect("win2 offscreen");
    let mut ctx_win2 = Context::new(Theme::dark());
    ctx_win2.set_windows(win2_key, &[Window::MAIN, win2_key]);
    ctx_win2.frame(&mut target_win2, &mut app);
    assert_eq!(app.active_window, win2_key);

    ctx_win2.input.push_shortcut(Shortcut::command('w').shift());
    let out_win2 = ctx_win2.frame(&mut target_win2, &mut app);
    assert!(out_win2.request_close);
    assert!(app.window.tabs.is_empty());
    assert!(app.window.explicitly_closed_last_tab);
    assert!(
        !app.window.explicitly_closed_final_window,
        "Window 2 was not the final live window when it emptied"
    );

    // Before Window 2's teardown runs, Window 1 closes via RequestClose (frame
    // on MAIN then click titlebar X), saving Window 1's snapshot.
    let mut target_main = Offscreen::new(1100.0, 700.0, 1.0).expect("main offscreen");
    let mut ctx_main = Context::new(Theme::dark());
    ctx_main.set_windows(Window::MAIN, &[Window::MAIN, win2_key]);
    ctx_main.frame(&mut target_main, &mut app);
    assert_eq!(app.active_window, Window::MAIN);
    let close_btn = app.window.titlebar_close_button_rect;
    assert!(close_btn.w > 0.0 && close_btn.h > 0.0);
    let center = (
        close_btn.x + close_btn.w * 0.5,
        close_btn.y + close_btn.h * 0.5,
    );
    ctx_main.input.pointer = Some(center);
    ctx_main.input.pressed = true;
    ctx_main.input.down = true;
    ctx_main.frame(&mut target_main, &mut app);
    ctx_main.input.pressed = false;
    ctx_main.input.released = true;
    ctx_main.input.down = false;
    let out_main = ctx_main.frame(&mut target_main, &mut app);
    ctx_main.input.released = false;
    assert!(
        out_main.request_close,
        "RequestClose on Window 1 must request close"
    );
    assert!(
        session_path.exists(),
        "RequestClose on Window 1 must save its snapshot"
    );
    let after_main_close = SessionStore::at_path(session_path.clone())
        .load()
        .expect("Window 1 snapshot exists after RequestClose");
    assert_eq!(
        after_main_close.windows[0].tabs[0].custom_title.as_deref(),
        Some("Win1 Saved Tab")
    );

    // Now Window 2's close_window_state runs (CPUI close_requested for the
    // previously emptied non-active window). It must NOT wipe Window 1's snapshot.
    assert!(app.close_requested(win2_key));
    let after_win2_teardown = SessionStore::at_path(session_path.clone())
        .load()
        .expect("Window 1 snapshot must survive Window 2 teardown");
    assert_eq!(after_win2_teardown.windows.len(), 1);
    assert_eq!(
        after_win2_teardown.windows[0].tabs[0]
            .custom_title
            .as_deref(),
        Some("Win1 Saved Tab")
    );
    drop(app);
    assert!(
        session_path.exists(),
        "session.toml must remain after Window 2 teardown + Drop"
    );
    let final_saved = SessionStore::at_path(session_path)
        .load()
        .expect("session.toml remains readable");
    assert_eq!(
        final_saved.windows[0].tabs[0].custom_title.as_deref(),
        Some("Win1 Saved Tab")
    );
}

#[test]
fn offscreen_session_explicit_flag_cleared_when_tab_spawned_or_merged_before_close() {
    use crate::profile::ProfileStore;

    // Part A: spawning a new tab (Ctrl+Shift+T) after an explicit-empty
    // state clears the flag so the window is saved instead of cleared.
    let dir_a = ScopedTempDir::new("flag_clear_spawn");
    let settings_path_a = dir_a.path.join("settings.toml");
    let session_path_a = dir_a.path.join("session.toml");
    let profiles_path_a = dir_a.path.join("profiles.toml");

    let mut settings_a = SettingsStore::load_from(settings_path_a);
    settings_a
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");

    let mut app_a = TermcApp::new_with_test_stores(
        settings_a,
        SessionStore::at_path(session_path_a.clone()),
        ProfileStore::load(profiles_path_a),
    );
    app_a.window.initialized = true;
    app_a.window.explicitly_closed_last_tab = true;
    app_a.window.explicitly_closed_final_window = true;
    // A flagged empty window requests close on every frame and does not
    // accept UI interaction; the flag is cleared by spawning a tab.
    let mut target_a = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx_a = Context::new(Theme::dark());
    let frame_out = ctx_a.frame(&mut target_a, &mut app_a);
    assert!(frame_out.request_close);
    let shell_a = app_a.services.default_shell();
    assert!(app_a.spawn_tab(&shell_a, cpui::Waker::new(|| {})).is_some());
    assert_eq!(app_a.window.tabs.len(), 1);
    assert!(
        !app_a.window.explicitly_closed_last_tab,
        "spawning a tab must clear explicitly_closed_last_tab"
    );
    assert!(!app_a.window.explicitly_closed_final_window);
    ctx_a.frame(&mut target_a, &mut app_a);
    ctx_a.input.push_shortcut(Shortcut::command('t').shift());
    ctx_a.frame(&mut target_a, &mut app_a);
    assert_eq!(app_a.window.tabs.len(), 2);
    // The re-spawned window now closes as a normal window and saves its tabs.

    assert!(app_a.close_requested(Window::MAIN));
    let saved_a = SessionStore::at_path(session_path_a)
        .load()
        .expect("window with spawned tab must be saved, not cleared");
    assert_eq!(saved_a.windows.len(), 1);
    assert_eq!(saved_a.windows[0].tabs.len(), 2);
    drop(app_a);

    // Spawning via spawn_tab directly into a flagged window clears the flag
    // even without going through the UI path.
    let mut app_c = TermcApp::new_with_test_stores(
        SettingsStore::load_from(dir_a.path.join("settings_c.toml")),
        SessionStore::at_path(dir_a.path.join("session_c.toml")),
        ProfileStore::load(dir_a.path.join("profiles_c.toml")),
    );
    app_c.window.initialized = true;
    app_c.window.explicitly_closed_last_tab = true;
    app_c.window.explicitly_closed_final_window = true;
    let shell = app_c.services.default_shell();
    let waker = cpui::Waker::new(|| {});
    assert!(app_c.spawn_tab(&shell, waker).is_some());
    assert!(
        !app_c.window.explicitly_closed_last_tab,
        "spawn_tab must clear explicitly_closed_last_tab"
    );
    assert!(!app_c.window.explicitly_closed_final_window);
    drop(app_c);

    // Part B: merging a tab into a target window clears that window's stale
    // explicit-close flag; when it later closes, its snapshot is saved.
    // Cross-window merge shares `merge_tab_into_window_core` with the drag
    // handler, so drive the core directly (no Ui needed).
    let dir_b = ScopedTempDir::new("flag_clear_merge");
    let settings_path_b = dir_b.path.join("settings.toml");
    let session_path_b = dir_b.path.join("session.toml");
    let profiles_path_b = dir_b.path.join("profiles.toml");

    let mut settings_b = SettingsStore::load_from(settings_path_b.clone());
    settings_b
        .update(|s| s.restore_previous_session = true)
        .expect("enable restore");

    let mut app_b = TermcApp::new_with_test_stores(
        settings_b,
        SessionStore::at_path(session_path_b.clone()),
        ProfileStore::load(profiles_path_b),
    );
    app_b.window.initialized = true;
    let (b1, _, _) = TrackingBackend::new();
    let t1 = app_b.window.tabs.add_tab(
        app_b.services.default_shell.clone(),
        TerminalState::new("Source".to_string(), GridSize::new(80, 24), b1),
    );
    app_b
        .window
        .tabs
        .set_tab_title(t1, Some("Merged Tab".to_string()));

    let win2_key = Window::named(("termc-window", 2u64));
    let (b2c, _, _) = TrackingBackend::new();
    let mut state2 = WindowState::new(2, app_b.services.settings_store.settings());
    state2.initialized = true;
    let host_tab = state2.tabs.add_tab(
        app_b.services.default_shell.clone(),
        TerminalState::new("Win2 Host".to_string(), GridSize::new(80, 24), b2c),
    );
    state2
        .tabs
        .set_tab_title(host_tab, Some("Win2 Host".to_string()));
    // Stale explicit-close flag on the target window before the merge.
    state2.explicitly_closed_last_tab = true;
    state2.explicitly_closed_final_window = true;
    app_b.inactive_windows.insert(win2_key, state2);
    app_b.next_window_id = 3;

    let outcome = app_b
        .merge_tab_into_window_core(t1, win2_key, 1, None)
        .expect("merge into Window 2");
    assert!(outcome.source_empty, "MAIN had only the merged tab");

    let merged_win2 = app_b
        .inactive_windows
        .get(&win2_key)
        .expect("win2 still tracked after merge");
    assert_eq!(merged_win2.tabs.len(), 2);
    assert!(
        !merged_win2.explicitly_closed_last_tab,
        "merging into a window must clear explicitly_closed_last_tab"
    );
    assert!(
        !merged_win2.explicitly_closed_final_window,
        "merging into a window must clear explicitly_closed_final_window"
    );

    // Close MAIN (empty after the transfer) and then Win2: the non-flagged
    // Win2 close must save the merged tabs rather than clear the snapshot.
    assert!(app_b.close_requested(Window::MAIN));
    assert!(app_b.close_requested(win2_key));
    let saved_b = SessionStore::at_path(session_path_b)
        .load()
        .expect("window with merged tab must be saved, not cleared");
    assert_eq!(saved_b.windows.len(), 1);
    assert_eq!(saved_b.windows[0].tabs.len(), 2);
    drop(app_b);
}

#[test]
fn offscreen_settings_default_shell_id_drives_startup_ctrl_shift_t_and_plus_button() {
    use crate::profile::ProfileStore;
    use crate::tabs::SessionTarget;

    let make_shell = |id: &str, name: &str| ShellProfile {
        id: id.to_string(),
        name: name.to_string(),
        program: id.to_string(),
        args: Vec::new(),
        cwd: None,
    };
    let shell_alpha = make_shell("shell-alpha", "Alpha Shell");
    let shell_beta = make_shell("shell-beta", "Beta Shell");
    let synthetic_shells = vec![shell_alpha.clone(), shell_beta.clone()];

    // Unit checks on resolve_default_shell: None / found / missing fallback.
    assert_eq!(
        resolve_default_shell(&synthetic_shells, None).id,
        "shell-alpha"
    );
    assert_eq!(
        resolve_default_shell(&synthetic_shells, Some("shell-beta")).id,
        "shell-beta"
    );
    assert_eq!(
        resolve_default_shell(&synthetic_shells, Some("nonexistent")).id,
        "shell-alpha"
    );

    let dir = ScopedTempDir::new("default_shell");
    let settings_path = dir.path.join("settings.toml");
    let session_path = dir.path.join("session.toml");
    let profiles_path = dir.path.join("profiles.toml");

    let mut app = TermcApp::new_with_test_stores(
        SettingsStore::load_from(settings_path.clone()),
        SessionStore::at_path(session_path.clone()),
        ProfileStore::load(profiles_path.clone()),
    );
    app.services.available_shells = synthetic_shells.clone();
    app.services.sync_default_shell();

    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());

    // Frame 1 (default_shell_id == None): startup tab launches available_shells[0] ("shell-alpha").
    ctx.frame(&mut target, &mut app);
    assert_eq!(app.window.tabs.len(), 1);
    assert!(matches!(
        &app.window.tabs.active_pane().unwrap().target,
        SessionTarget::Local(s) if s.id == "shell-alpha"
    ));

    // Update default_shell_id in Settings -> persists settings.toml & updates AppServices::default_shell().
    app.update_settings(|s| s.default_shell_id = Some("shell-beta".to_string()));
    assert_eq!(app.services.default_shell().id, "shell-beta");
    assert_eq!(app.services.default_shell.id, "shell-beta");
    let persisted = SettingsStore::load_from(settings_path.clone());
    assert_eq!(
        persisted.settings().default_shell_id.as_deref(),
        Some("shell-beta")
    );

    // Ctrl+Shift+T must spawn "shell-beta".
    ctx.input.push_shortcut(Shortcut::command('t').shift());
    ctx.frame(&mut target, &mut app);
    assert_eq!(app.window.tabs.len(), 2);
    assert!(matches!(
        &app.window.tabs.active_pane().unwrap().target,
        SessionTarget::Local(s) if s.id == "shell-beta"
    ));

    // Clicking titlebar "+" New Tab button must also spawn "shell-beta".
    let plus_rect = app
        .window
        .titlebar_new_tab_button_rect
        .expect("titlebar + button rect");
    click_rect(&mut ctx, &mut target, &mut app, plus_rect);
    assert_eq!(app.window.tabs.len(), 3);
    assert!(matches!(
        &app.window.tabs.active_pane().unwrap().target,
        SessionTarget::Local(s) if s.id == "shell-beta"
    ));

    // Unknown default_shell_id falls back to available_shells[0] ("shell-alpha").
    app.update_settings(|s| s.default_shell_id = Some("removed-shell".to_string()));
    assert_eq!(app.services.default_shell().id, "shell-alpha");
    ctx.input.push_shortcut(Shortcut::command('t').shift());
    ctx.frame(&mut target, &mut app);
    assert!(matches!(
        &app.window.tabs.active_pane().unwrap().target,
        SessionTarget::Local(s) if s.id == "shell-alpha"
    ));

    // Restore "shell-beta" in settings.toml and verify a brand-new TermcApp's initial startup tab picks it.
    app.update_settings(|s| s.default_shell_id = Some("shell-beta".to_string()));
    app.window.tabs.close_all();

    let mut fresh = TermcApp::new_with_test_stores(
        SettingsStore::load_from(settings_path),
        SessionStore::at_path(session_path),
        ProfileStore::load(profiles_path),
    );
    fresh.services.available_shells = synthetic_shells;
    fresh.services.sync_default_shell();
    ctx.frame(&mut target, &mut fresh);
    assert_eq!(fresh.window.tabs.len(), 1);
    assert!(matches!(
        &fresh.window.tabs.active_pane().unwrap().target,
        SessionTarget::Local(s) if s.id == "shell-beta"
    ));
    fresh.window.tabs.close_all();
}

#[test]
fn offscreen_settings_syncs_font_size_cursor_blink_and_scrollback_across_all_open_windows() {
    use crate::ui::settings::SettingsCategory;

    let mut app = TermcApp::new();
    app.window.initialized = true;
    let (b1, _, _) = TrackingBackend::new();
    app.window.tabs.add_tab(
        app.services.default_shell(),
        TerminalState::new("Win1".to_string(), GridSize::new(80, 24), b1),
    );

    // Create a second open window in inactive_windows with its own live terminal pane.
    let win2 = Window::named(("termc-window", 2u64));
    let mut state2 = WindowState::new(2, app.services.settings_store.settings());
    state2.initialized = true;
    let (b2, _, _) = TrackingBackend::new();
    state2.tabs.add_tab(
        app.services.default_shell(),
        TerminalState::new("Win2".to_string(), GridSize::new(80, 24), b2),
    );
    app.inactive_windows.insert(win2, state2);
    app.next_window_id = 3;

    let mut target_main = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen main");
    let mut ctx_main = Context::new(Theme::dark());
    ctx_main.set_windows(Window::MAIN, &[Window::MAIN, win2]);
    ctx_main.frame(&mut target_main, &mut app);

    // Open Settings -> Terminal in Window::MAIN.
    ctx_main.input.push_shortcut(Shortcut::command(','));
    ctx_main.frame(&mut target_main, &mut app);
    let term_cat = app
        .window
        .overlays
        .settings
        .category_rects
        .iter()
        .find(|(c, _)| *c == SettingsCategory::Terminal)
        .map(|(_, r)| *r)
        .expect("Terminal category rect");
    click_rect(&mut ctx_main, &mut target_main, &mut app, term_cat);

    // 1. Increase font size in Settings -> updates BOTH active window AND inactive win2 immediately.
    let rev_before_font = app.inactive_windows[&win2]
        .tabs
        .active_pane()
        .unwrap()
        .terminal
        .revision();
    let plus_btn = app
        .window
        .overlays
        .settings
        .content_rects
        .font_plus_btn
        .expect("font plus btn");
    click_rect(&mut ctx_main, &mut target_main, &mut app, plus_btn);
    assert_eq!(app.window.font_size, 15.0);
    assert_eq!(app.inactive_windows[&win2].font_size, 15.0);
    let rev_after_font = app.inactive_windows[&win2]
        .tabs
        .active_pane()
        .unwrap()
        .terminal
        .revision();
    assert!(
        rev_after_font > rev_before_font,
        "inactive window terminal revision must bump on font_size change"
    );

    // 2. Reset font size -> resets BOTH active window AND inactive win2 immediately.
    let reset_btn = app
        .window
        .overlays
        .settings
        .content_rects
        .font_reset_btn
        .expect("font reset btn");
    click_rect(&mut ctx_main, &mut target_main, &mut app, reset_btn);
    assert_eq!(app.window.font_size, 14.0);
    assert_eq!(app.inactive_windows[&win2].font_size, 14.0);
    let rev_after_reset = app.inactive_windows[&win2]
        .tabs
        .active_pane()
        .unwrap()
        .terminal
        .revision();
    assert!(rev_after_reset > rev_after_font);

    // 3. Toggle cursor_blink OFF -> updates BOTH active window AND inactive win2 immediately.
    let blink_sw = app
        .window
        .overlays
        .settings
        .content_rects
        .cursor_blink_switch
        .expect("cursor blink switch");
    click_rect(&mut ctx_main, &mut target_main, &mut app, blink_sw);
    assert!(!app.window.cursor_blink);
    assert!(!app.inactive_windows[&win2].cursor_blink);
    let rev_after_blink = app.inactive_windows[&win2]
        .tabs
        .active_pane()
        .unwrap()
        .terminal
        .revision();
    assert!(
        rev_after_blink > rev_after_reset,
        "inactive window terminal revision must bump on cursor_blink change"
    );

    // 4. Update scrollback lines to 50,000 -> updates live panes in BOTH active AND inactive windows.
    let scroll_50k = app
        .window
        .overlays
        .settings
        .content_rects
        .scrollback_presets
        .iter()
        .find(|(n, _)| *n == 50_000)
        .map(|(_, r)| *r)
        .expect("50,000 scrollback preset");
    click_rect(&mut ctx_main, &mut target_main, &mut app, scroll_50k);
    assert_eq!(
        app.window
            .tabs
            .active_pane()
            .unwrap()
            .terminal
            .scrollback_lines(),
        50_000
    );
    assert_eq!(
        app.inactive_windows[&win2]
            .tabs
            .active_pane()
            .unwrap()
            .terminal
            .scrollback_lines(),
        50_000
    );
    let rev_after_scrollback = app.inactive_windows[&win2]
        .tabs
        .active_pane()
        .unwrap()
        .terminal
        .revision();
    assert!(rev_after_scrollback > rev_after_blink);

    // Render a frame on win2 to verify it renders cleanly with synced settings.
    let mut target_win2 = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen win2");
    let mut ctx_win2 = Context::new(Theme::dark());
    ctx_win2.set_windows(win2, &[Window::MAIN, win2]);
    ctx_win2.frame(&mut target_win2, &mut app);
    assert_eq!(app.active_window, win2);
    assert_eq!(app.window.font_size, 14.0);
    assert!(!app.window.cursor_blink);

    app.close_all_windows();
}

#[test]
fn offscreen_settings_language_toggle_switches_locale_live_persists_and_reloads() {
    use crate::i18n::{LanguagePreference, ResolvedLocale, apply_locale, current_locale, t};
    use crate::profile::ProfileStore;
    use crate::ui::settings::SettingsCategory;

    struct LocaleGuard;
    impl Drop for LocaleGuard {
        fn drop(&mut self) {
            let _ = apply_locale(LanguagePreference::Auto);
        }
    }
    let _reset = LocaleGuard;

    let dir = ScopedTempDir::new("language_toggle");
    let settings_path = dir.path.join("settings.toml");
    let session_path = dir.path.join("session.toml");
    let profiles_path = dir.path.join("profiles.toml");

    let mut app = TermcApp::new_with_test_stores(
        SettingsStore::load_from(settings_path.clone()),
        SessionStore::at_path(session_path.clone()),
        ProfileStore::load(profiles_path.clone()),
    );
    app.window.initialized = true;
    let (b1, _, _) = TrackingBackend::new();
    app.window.tabs.add_tab(
        app.services.default_shell.clone(),
        TerminalState::new("Local".to_string(), GridSize::new(80, 24), b1),
    );

    let mut target = Offscreen::new(1100.0, 700.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::dark());
    ctx.frame(&mut target, &mut app);

    // Open Settings -> Appearance via Ctrl+,.
    ctx.input.push_shortcut(Shortcut::command(','));
    ctx.frame(&mut target, &mut app);
    assert!(app.window.overlays.settings.open);
    assert_eq!(
        app.window.overlays.settings.active_category,
        SettingsCategory::Appearance
    );

    // Initial state: Auto -> English.
    assert_eq!(
        app.services.settings_store.settings().language,
        LanguagePreference::Auto
    );
    assert_eq!(current_locale(), ResolvedLocale::En);
    assert_eq!(SettingsCategory::Appearance.label(), "Appearance");
    assert_eq!(ctx.locale(), cpui::Locale::en());
    let en_pixels = target.snapshot().pixels.clone();

    let auto_btn = app
        .window
        .overlays
        .settings
        .content_rects
        .language_auto_btn
        .expect("Auto language button rect");
    let en_btn = app
        .window
        .overlays
        .settings
        .content_rects
        .language_en_btn
        .expect("English language button rect");
    let zh_btn = app
        .window
        .overlays
        .settings
        .content_rects
        .language_zh_cn_btn
        .expect("Simplified Chinese language button rect");
    assert!(auto_btn.right() <= en_btn.x + 1.0);
    assert!(en_btn.right() <= zh_btn.x + 1.0);

    // Click 简体中文 -> switches locale live, updates CPUI locale, redraws, and persists.
    click_rect(&mut ctx, &mut target, &mut app, zh_btn);
    assert_eq!(
        app.services.settings_store.settings().language,
        LanguagePreference::ZhCn
    );
    assert_eq!(current_locale(), ResolvedLocale::ZhCn);
    assert_eq!(SettingsCategory::Appearance.label(), "外观");
    assert_eq!(t!("settings.appearance.tab_bar_mode"), "标签栏模式");
    assert_eq!(ctx.locale(), cpui::Locale::zh_cn());
    let zh_pixels = target.snapshot().pixels.clone();
    assert_ne!(
        en_pixels, zh_pixels,
        "switching English -> 简体中文 must visibly change rendered Settings pixels"
    );
    let saved_zh = std::fs::read_to_string(&settings_path).expect("read settings.toml");
    assert!(
        saved_zh.contains(r#"language = "zh-CN""#),
        "expected language = \"zh-CN\" in settings.toml:\n{saved_zh}"
    );

    // Fresh TermcApp loaded from settings.toml applies ZhCn on startup.
    let mut reloaded = TermcApp::new_with_test_stores(
        SettingsStore::load_from(settings_path.clone()),
        SessionStore::at_path(session_path),
        ProfileStore::load(profiles_path),
    );
    assert_eq!(
        reloaded.services.settings_store.settings().language,
        LanguagePreference::ZhCn
    );
    assert_eq!(current_locale(), ResolvedLocale::ZhCn);
    reloaded.window.tabs.close_all();

    // Click English -> switches back to English live and persists.
    let en_btn = app
        .window
        .overlays
        .settings
        .content_rects
        .language_en_btn
        .expect("English language button rect");
    click_rect(&mut ctx, &mut target, &mut app, en_btn);
    assert_eq!(
        app.services.settings_store.settings().language,
        LanguagePreference::En
    );
    assert_eq!(current_locale(), ResolvedLocale::En);
    assert_eq!(SettingsCategory::Appearance.label(), "Appearance");
    assert_eq!(ctx.locale(), cpui::Locale::en());
    let saved_en = std::fs::read_to_string(&settings_path).expect("read settings.toml");
    assert!(
        saved_en.contains(r#"language = "en""#),
        "expected language = \"en\" in settings.toml:\n{saved_en}"
    );

    // Click Auto -> persists "auto" and resolves to English in tests.
    let auto_btn = app
        .window
        .overlays
        .settings
        .content_rects
        .language_auto_btn
        .expect("Auto language button rect");
    click_rect(&mut ctx, &mut target, &mut app, auto_btn);
    assert_eq!(
        app.services.settings_store.settings().language,
        LanguagePreference::Auto
    );
    assert_eq!(current_locale(), ResolvedLocale::En);
    let saved_auto = std::fs::read_to_string(&settings_path).expect("read settings.toml");
    assert!(
        saved_auto.contains(r#"language = "auto""#),
        "expected language = \"auto\" in settings.toml:\n{saved_auto}"
    );

    app.window.tabs.close_all();
}
