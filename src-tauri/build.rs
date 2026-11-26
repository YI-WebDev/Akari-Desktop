// Declares the app's own commands so tauri-build generates `allow-<command>`
// permissions for them. Capabilities then grant them per window
// (capabilities/main.json). See docs/ARCHITECTURE.md §5.1.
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
            "events_subscribe",
            "open_external",
        ]),
    ))
    .expect("failed to run tauri-build");
}
