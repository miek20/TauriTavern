use async_trait::async_trait;

use tt_domain::errors::DomainError;
use tt_domain::models::extension::{
    Extension, ExtensionBranch, ExtensionInstallResult, ExtensionUpdateResult, ExtensionVersion,
    GitRemote, GuinevereThemeCatalog, GuinevereThemeInstallResult,
};

#[async_trait]
pub trait ExtensionRepository: Send + Sync {
    /// Discover all available extensions
    async fn discover_extensions(&self) -> Result<Vec<Extension>, DomainError>;

    async fn install_extension(
        &self,
        remote: &GitRemote,
        global: bool,
        branch: Option<String>,
    ) -> Result<ExtensionInstallResult, DomainError>;

    /// Update an extension
    async fn update_extension(
        &self,
        extension_name: &str,
        global: bool,
    ) -> Result<ExtensionUpdateResult, DomainError>;

    /// Delete an extension
    async fn delete_extension(&self, extension_name: &str, global: bool)
    -> Result<(), DomainError>;

    /// Get extension version information
    async fn get_extension_version(
        &self,
        extension_name: &str,
        global: bool,
    ) -> Result<ExtensionVersion, DomainError>;

    /// List remote branches available to an extension.
    async fn get_extension_branches(
        &self,
        extension_name: &str,
        global: bool,
    ) -> Result<Vec<ExtensionBranch>, DomainError>;

    /// Switch an extension to a remote branch.
    async fn switch_extension_branch(
        &self,
        extension_name: &str,
        branch: &str,
        global: bool,
    ) -> Result<(), DomainError>;

    /// Move an extension between local and global directories
    async fn move_extension(
        &self,
        extension_name: &str,
        source: &str,
        destination: &str,
    ) -> Result<(), DomainError>;

    /// List theme folders available to Guinevere UI Extension.
    async fn list_guinevere_themes(&self) -> Result<GuinevereThemeCatalog, DomainError>;

    /// Validate and install a Guinevere theme pack ZIP into the user's extension directory.
    async fn install_guinevere_theme(
        &self,
        file_name: &str,
        zip_bytes: Vec<u8>,
    ) -> Result<GuinevereThemeInstallResult, DomainError>;
}
