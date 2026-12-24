use garcon_contract::chat_modes::PermissionMode;

pub fn provider_startup_permission_mode(mode: Option<PermissionMode>) -> PermissionMode {
    match mode {
        Some(PermissionMode::ManualBypass) | None => PermissionMode::Default,
        Some(mode) => mode,
    }
}
