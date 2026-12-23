use gpui::App;

/// Whether the user asked for less motion.
pub(crate) fn reduce_motion(cx: &App) -> bool {
    // Headless windows use the preference set on the test app.
    #[cfg(all(target_os = "macos", not(test)))]
    if objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion() {
        return true;
    }
    cx.reduce_motion()
}
