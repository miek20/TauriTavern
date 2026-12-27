use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use tauri::{State, WebviewWindow};

use crate::app::AppState;
use crate::presentation::commands::helpers::{
    ensure_ios_policy_allows, log_command, map_command_error,
};
use crate::presentation::commands::import_source::ImportSources;
use crate::presentation::errors::CommandError;
use tt_domain::ios_policy::IosPolicyScope;
use tt_domain::models::extension::{
    Extension, ExtensionBranch, ExtensionInstallResult, ExtensionUpdateResult, ExtensionVersion,
    GuinevereThemeCatalog, GuinevereThemeInstallResult,
};

const MAX_GUINEVERE_THEME_ZIP_BYTES: usize = 20 * 1024 * 1024;
const MAX_GUINEVERE_THEME_BASE64_LEN: usize = MAX_GUINEVERE_THEME_ZIP_BYTES.div_ceil(3) * 4;

#[tauri::command]
pub async fn get_extensions(
    app_state: State<'_, Arc<AppState>>,
) -> Result<Vec<Extension>, CommandError> {
    log_command("get_extensions");

    let mut extensions = app_state
        .services
        .extension_service
        .get_extensions()
        .await
        .map_err(map_command_error("Failed to get extensions"))?;

    if app_state.ios_policy.scope == IosPolicyScope::Ios {
        let allow_third_party = app_state
            .ios_policy
            .capabilities
            .extensions
            .third_party_execution;
        let system_allowlist = &app_state
            .ios_policy
            .capabilities
            .extensions
            .system_allowlist;

        let before = extensions.len();
        extensions.retain(|extension| match extension.extension_type {
            tt_domain::models::extension::ExtensionType::System => {
                system_allowlist.allows(&extension.name)
            }
            tt_domain::models::extension::ExtensionType::Local
            | tt_domain::models::extension::ExtensionType::Global => allow_third_party,
        });

        let filtered = before.saturating_sub(extensions.len());
        if filtered > 0 {
            tracing::info!(
                filtered,
                before,
                profile = ?app_state.ios_policy.profile,
                "iOS policy filtered extensions during discovery"
            );
        }
    }

    Ok(extensions)
}

#[tauri::command]
pub async fn install_extension(
    window: WebviewWindow,
    url: String,
    global: bool,
    branch: Option<String>,
    locale: String,
    app_state: State<'_, Arc<AppState>>,
) -> Result<ExtensionInstallResult, CommandError> {
    log_command("install_extension");

    ensure_ios_policy_allows(
        &app_state.ios_policy,
        app_state
            .ios_policy
            .capabilities
            .extensions
            .third_party_management,
        "extensions.third_party_management",
    )?;

    let sources = ImportSources::new(&window, &app_state, &locale);
    app_state
        .services
        .extension_service
        .install_extension(&url, global, branch, &sources)
        .await
        .map_err(map_command_error("Failed to install extension"))
}

#[tauri::command]
pub async fn update_extension(
    extension_name: String,
    global: bool,
    app_state: State<'_, Arc<AppState>>,
) -> Result<ExtensionUpdateResult, CommandError> {
    log_command(format!("update_extension {}", extension_name));

    ensure_ios_policy_allows(
        &app_state.ios_policy,
        app_state
            .ios_policy
            .capabilities
            .extensions
            .third_party_management,
        "extensions.third_party_management",
    )?;

    app_state
        .services
        .extension_service
        .update_extension(&extension_name, global)
        .await
        .map_err(map_command_error("Failed to update extension"))
}

#[tauri::command]
pub async fn delete_extension(
    extension_name: String,
    global: bool,
    app_state: State<'_, Arc<AppState>>,
) -> Result<(), CommandError> {
    log_command(format!("delete_extension {}", extension_name));

    ensure_ios_policy_allows(
        &app_state.ios_policy,
        app_state
            .ios_policy
            .capabilities
            .extensions
            .third_party_management,
        "extensions.third_party_management",
    )?;

    app_state
        .services
        .extension_service
        .delete_extension(&extension_name, global)
        .await
        .map_err(map_command_error("Failed to delete extension"))
}

#[tauri::command]
pub async fn get_extension_version(
    extension_name: String,
    global: bool,
    app_state: State<'_, Arc<AppState>>,
) -> Result<ExtensionVersion, CommandError> {
    log_command(format!("get_extension_version {}", extension_name));

    ensure_ios_policy_allows(
        &app_state.ios_policy,
        app_state
            .ios_policy
            .capabilities
            .extensions
            .third_party_management,
        "extensions.third_party_management",
    )?;

    app_state
        .services
        .extension_service
        .get_extension_version(&extension_name, global)
        .await
        .map_err(map_command_error("Failed to get extension version"))
}

#[tauri::command]
pub async fn get_extension_branches(
    extension_name: String,
    global: bool,
    app_state: State<'_, Arc<AppState>>,
) -> Result<Vec<ExtensionBranch>, CommandError> {
    log_command(format!("get_extension_branches {}", extension_name));

    ensure_ios_policy_allows(
        &app_state.ios_policy,
        app_state
            .ios_policy
            .capabilities
            .extensions
            .third_party_management,
        "extensions.third_party_management",
    )?;

    app_state
        .services
        .extension_service
        .get_extension_branches(&extension_name, global)
        .await
        .map_err(map_command_error("Failed to get extension branches"))
}

#[tauri::command]
pub async fn switch_extension_branch(
    extension_name: String,
    branch: String,
    global: bool,
    app_state: State<'_, Arc<AppState>>,
) -> Result<(), CommandError> {
    log_command(format!(
        "switch_extension_branch {} to {}",
        extension_name, branch
    ));

    ensure_ios_policy_allows(
        &app_state.ios_policy,
        app_state
            .ios_policy
            .capabilities
            .extensions
            .third_party_management,
        "extensions.third_party_management",
    )?;

    app_state
        .services
        .extension_service
        .switch_extension_branch(&extension_name, &branch, global)
        .await
        .map_err(map_command_error("Failed to switch extension branch"))
}

#[tauri::command]
pub async fn move_extension(
    extension_name: String,
    source: String,
    destination: String,
    app_state: State<'_, Arc<AppState>>,
) -> Result<(), CommandError> {
    log_command(format!(
        "move_extension {} from {} to {}",
        extension_name, source, destination
    ));

    ensure_ios_policy_allows(
        &app_state.ios_policy,
        app_state
            .ios_policy
            .capabilities
            .extensions
            .third_party_management,
        "extensions.third_party_management",
    )?;

    app_state
        .services
        .extension_service
        .move_extension(&extension_name, &source, &destination)
        .await
        .map_err(map_command_error("Failed to move extension"))
}

#[tauri::command]
pub async fn list_guinevere_themes(
    app_state: State<'_, Arc<AppState>>,
) -> Result<GuinevereThemeCatalog, CommandError> {
    log_command("list_guinevere_themes");

    ensure_ios_policy_allows(
        &app_state.ios_policy,
        app_state
            .ios_policy
            .capabilities
            .extensions
            .third_party_execution,
        "extensions.third_party_execution",
    )?;

    app_state
        .services
        .extension_service
        .list_guinevere_themes()
        .await
        .map_err(map_command_error("Failed to list Guinevere themes"))
}

#[tauri::command]
pub async fn install_guinevere_theme(
    name: String,
    data: String,
    app_state: State<'_, Arc<AppState>>,
) -> Result<GuinevereThemeInstallResult, CommandError> {
    log_command("install_guinevere_theme");

    ensure_ios_policy_allows(
        &app_state.ios_policy,
        app_state
            .ios_policy
            .capabilities
            .extensions
            .third_party_management,
        "extensions.third_party_management",
    )?;

    if data.is_empty() || data.len() > MAX_GUINEVERE_THEME_BASE64_LEN {
        return Err(CommandError::BadRequest(
            "Upload a theme ZIP of at most 20 MiB.".to_string(),
        ));
    }

    let zip_bytes = BASE64_STANDARD
        .decode(&data)
        .map_err(|_| CommandError::BadRequest("Upload a theme ZIP of at most 20 MiB.".to_string()))?;

    app_state
        .services
        .extension_service
        .install_guinevere_theme(&name, zip_bytes)
        .await
        .map_err(map_command_error("Failed to install Guinevere theme"))
}
