// Declares the app's own commands so tauri-build generates `allow-<command>`
// permissions for them. Capabilities then grant them per window
// (capabilities/main.json, capabilities/picker.json; both are listed in
// tauri.conf.json, which names its capabilities explicitly). See
// docs/ARCHITECTURE.md §5.1.
fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "storage_get",
            "storage_get_keys",
            "storage_set",
            "storage_remove",
            "keep_get",
            "keep_set",
            "keep_remove",
            "session_get",
            "session_set",
            "session_remove",
            "alarm_create",
            "alarm_clear",
            "clipboard_schedule_clear",
            "clipboard_copy",
            "save_file",
            "migrate_adopt",
            "desktop_settings_get",
            "desktop_settings_set",
            "autostart_get",
            "autostart_set",
            "events_subscribe",
            "open_external",
            // Filling another app (capabilities/picker.json, and
            // appfill_reply in capabilities/main.json).
            "appfill_view",
            "appfill_subscribe",
            "appfill_choose",
            "appfill_copy",
            "appfill_cancel",
            "appfill_layout",
            "appfill_drag",
            "appfill_reply",
        ]),
    ))
    .expect("failed to run tauri-build");
}
