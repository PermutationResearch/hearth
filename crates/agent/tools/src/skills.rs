//! Lazy skill descriptors for the minimal tool ABI.
//!
//! A descriptor is bounded metadata only. Constructing a catalog never reads
//! the SkillBank, scans a workspace, or loads a prompt body. The host supplies
//! the loader closure when a selected skill is actually needed. Company OS and
//! research consumers may keep their full SkillBank behind this seam without
//! making it part of the minimal process.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Small, prompt-free metadata used to discover a skill.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SkillDescriptor {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Host-owned opaque locator. It is never opened by this module.
    pub locator: String,
}

impl SkillDescriptor {
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        locator: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            capabilities: Vec::new(),
            locator: locator.into(),
        }
    }

    #[must_use]
    pub fn with_capabilities(
        mut self,
        capabilities: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.capabilities = capabilities.into_iter().map(Into::into).collect();
        self
    }
}

/// Prompt material returned by an explicit host load.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoadedSkill {
    pub descriptor: SkillDescriptor,
    pub prompt: String,
}

/// Descriptor-only catalog. It is intentionally not a filesystem or SkillBank
/// implementation; the caller decides how to resolve a selected locator.
#[derive(Clone, Debug, Default)]
pub struct LazySkillCatalog {
    descriptors: BTreeMap<String, SkillDescriptor>,
}

impl LazySkillCatalog {
    #[must_use]
    pub fn new(descriptors: impl IntoIterator<Item = SkillDescriptor>) -> Self {
        let mut catalog = Self::default();
        for descriptor in descriptors {
            catalog.insert(descriptor);
        }
        catalog
    }

    pub fn insert(&mut self, descriptor: SkillDescriptor) {
        self.descriptors.insert(descriptor.name.clone(), descriptor);
    }

    pub fn descriptors(&self) -> impl Iterator<Item = &SkillDescriptor> {
        self.descriptors.values()
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&SkillDescriptor> {
        self.descriptors.get(name)
    }

    /// Loads exactly one selected descriptor through a host-provided loader.
    /// The closure receives the opaque locator and owns all I/O and policy.
    pub fn load<F>(&self, name: &str, loader: F) -> Result<LoadedSkill, SkillLoadError>
    where
        F: FnOnce(&str) -> Result<String, String>,
    {
        let descriptor = self
            .get(name)
            .ok_or_else(|| SkillLoadError::Unknown(name.to_owned()))?
            .clone();
        let prompt = loader(&descriptor.locator).map_err(SkillLoadError::Loader)?;
        Ok(LoadedSkill { descriptor, prompt })
    }
}

#[derive(Debug, thiserror::Error, Eq, PartialEq)]
pub enum SkillLoadError {
    #[error("skill descriptor `{0}` is not registered")]
    Unknown(String),
    #[error("skill loader failed: {0}")]
    Loader(String),
}

#[cfg(test)]
mod tests {
    use super::{LazySkillCatalog, SkillDescriptor, SkillLoadError};

    #[test]
    fn catalog_stores_descriptors_without_loading_prompt_bodies() {
        let catalog = LazySkillCatalog::new([SkillDescriptor::new(
            "rust",
            "Rust implementation help",
            "skill://rust",
        )]);
        assert_eq!(catalog.descriptors().count(), 1);
        assert_eq!(catalog.get("rust").unwrap().locator, "skill://rust");
    }

    #[test]
    fn only_selected_skill_invokes_the_host_loader() {
        let catalog = LazySkillCatalog::new([SkillDescriptor::new(
            "rust",
            "Rust implementation help",
            "skill://rust",
        )]);
        let loaded = catalog
            .load("rust", |locator| {
                assert_eq!(locator, "skill://rust");
                Ok("prompt body".to_owned())
            })
            .unwrap();
        assert_eq!(loaded.prompt, "prompt body");
        assert_eq!(
            catalog.load("missing", |_| Ok(String::new())),
            Err(SkillLoadError::Unknown("missing".into()))
        );
    }
}
