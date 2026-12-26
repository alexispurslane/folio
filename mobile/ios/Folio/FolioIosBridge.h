#ifndef FOLIO_IOS_BRIDGE_H
#define FOLIO_IOS_BRIDGE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/// C-ABI callback vtable matching `FolioIosHostVtable` in `crates/folio-ui/src/ios_shell.rs`.
typedef struct FolioIosHostVtable {
    void (*set_ime_state)(
        bool enabled,
        int32_t purpose,
        float x,
        float y,
        float width,
        float height
    );
    void (*set_surrounding_text)(
        bool active,
        const char *text_utf8,
        uintptr_t cursor_utf16,
        uintptr_t anchor_utf16,
        bool has_prev_block
    );
    void (*clipboard_write)(const char *utf8_text);
    char *(*clipboard_read)(void);
    void (*free_host_string)(char *ptr);
    void (*open_file_picker)(uint64_t request_id, const char *accept_utf8);
    void (*save_file_bytes)(
        const char *suggested_name_utf8,
        const char *mime_type_utf8,
        const uint8_t *bytes,
        uintptr_t len
    );
    void (*set_theme)(const char *hex_bg_utf8, bool is_dark);
    void (*open_url)(const char *url_utf8);
    void (*set_undo_state)(bool can_undo, bool can_redo);
    void (*set_theme_follows_system)(bool follows_system);
    bool (*open_oauth_auth_sheet)(
        const char *auth_url_utf8,
        const char *redirect_prefix_utf8
    );
    void (*request_show_keyboard)(void);
    void (*request_vsync_frame)(void);
} FolioIosHostVtable;

/// Rust entry points exported by `crates/folio-ui/src/ios_shell.rs`.
void folio_ios_register_host_callbacks(FolioIosHostVtable vtable);
void folio_ios_main(
    const char *bundle_resource_dir,
    const char *app_support_dir,
    const char *documents_dir,
    const char *cache_dir
);
void folio_ios_on_safe_insets(
    double top,
    double right,
    double bottom,
    double left,
    double ime_bottom
);
void folio_ios_on_clipboard_meta_changed(bool has_text, bool external_changed);
void folio_ios_on_surrounding_replace(
    uintptr_t delete_before_chars,
    uintptr_t delete_after_chars,
    const char *utf8_text
);
void folio_ios_on_surrounding_merge_prev(void);
void folio_ios_on_surrounding_insert_paragraph_break(void);
void folio_ios_on_ime_preedit(
    const char *utf8_text,
    intptr_t cursor_start_utf8,
    intptr_t cursor_end_utf8
);
void folio_ios_on_ime_commit(const char *utf8_text);
void folio_ios_on_undo(void);
void folio_ios_on_redo(void);
char *folio_ios_get_surrounding_json(void);
void folio_ios_free_rust_string(char *ptr);
void folio_ios_on_picked_file(
    uint64_t request_id,
    const char *name_utf8,
    const uint8_t *bytes,
    uintptr_t len
);
void folio_ios_on_external_bytes(
    const char *name_utf8,
    const uint8_t *bytes,
    uintptr_t len
);
void folio_ios_on_oauth_callback_url(const char *url_utf8);
void folio_ios_on_oauth_auth_sheet_cancelled(void);
void folio_ios_on_system_appearance_changed(bool is_dark);
void folio_ios_on_vsync_frame(int64_t frame_time_nanos);
void folio_ios_on_lifecycle_suspended(void);

/// Registers the UIKit host vtable and lifecycle observers before `folio_ios_main` starts
/// `winit`'s `UIApplicationMain` loop.
void folio_ios_bridge_install(void);

#ifdef __cplusplus
}
#endif

#endif /* FOLIO_IOS_BRIDGE_H */
