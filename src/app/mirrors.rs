use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use elemental::{
    addon::AUTHLIB_INJECTOR_OFFICIAL_URL,
    driver::drivers::{
        fabric::FabricOrigin, forge::ForgeOrigin, neoforge::NeoForgeOrigin, quilt::QuiltOrigin,
        vanilla::source::VanillaOrigin,
    },
    launcher::DriverOrigins,
};
use serde::Deserialize;

const MIRRORS_DIR: &str = "mirrors";
const MIRROR_EXTENSION: &str = "toml";
const CONFIG_DIR: &str = ".elemental";

/// An external mirror profile discovered from `<exe_dir>/mirrors/<id>.toml` or
/// `<storage_root>/.elemental/mirrors/<id>.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorProfile {
    pub id: String,
    pub name: String,
    pub origins: BTreeMap<String, String>,
    pub addons: BTreeMap<String, BTreeMap<String, String>>,
    pub path: PathBuf,
}

#[derive(Debug, Deserialize)]
struct RawMirrorProfile {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    origins: BTreeMap<String, String>,
    #[serde(default)]
    addons: BTreeMap<String, BTreeMap<String, String>>,
}

/// Returns the user-writable mirrors directory under the active storage root.
pub fn user_mirrors_dir(storage_root: &Path) -> PathBuf {
    storage_root.join(CONFIG_DIR).join(MIRRORS_DIR)
}

/// Discovers external mirror profiles from:
/// 1. `<executable_dir>/mirrors/*.toml`
/// 2. `<storage_root>/.elemental/mirrors/*.toml` (overrides matching IDs from step 1)
///
/// Unreadable or malformed `.toml` files are skipped safely so broken files never
/// prevent the launcher from starting.
pub fn discover_mirrors(storage_root: &Path) -> Vec<MirrorProfile> {
    let mut by_id = BTreeMap::<String, MirrorProfile>::new();
    if let Some(exe_dir) = exe_mirrors_dir() {
        load_dir(&exe_dir, &mut by_id);
    }
    load_dir(&user_mirrors_dir(storage_root), &mut by_id);

    let mut profiles: Vec<MirrorProfile> = by_id.into_values().collect();
    profiles.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });
    profiles
}

pub fn find_mirror(storage_root: &Path, id: &str) -> Option<MirrorProfile> {
    discover_mirrors(storage_root)
        .into_iter()
        .find(|profile| profile.id == id)
}

pub fn resolve_origin_key(key: &str) -> Result<&str> {
    let trimmed = key.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let parsed = reqwest::Url::parse(trimmed)
            .with_context(|| format!("invalid upstream origin URL: {trimmed}"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            bail!("upstream origin must use http:// or https://: {trimmed}");
        }
        return Ok(trimmed);
    }
    let resolved = match trimmed {
        "mojang.launcher_meta" => VanillaOrigin::LauncherMeta.as_ref(),
        "mojang.piston_meta" => VanillaOrigin::PistonMeta.as_ref(),
        "mojang.piston_data" => VanillaOrigin::PistonData.as_ref(),
        "mojang.resources" => VanillaOrigin::Resources.as_ref(),
        "mojang.libraries" => VanillaOrigin::Libraries.as_ref(),
        "fabric.meta" => FabricOrigin::Meta.as_ref(),
        "fabric.maven" => FabricOrigin::Maven.as_ref(),
        "quilt.meta" => QuiltOrigin::Meta.as_ref(),
        "quilt.maven" => QuiltOrigin::Maven.as_ref(),
        "forge.maven" => ForgeOrigin.as_ref(),
        "neoforge.maven" => NeoForgeOrigin.as_ref(),
        "authlib_injector" => AUTHLIB_INJECTOR_OFFICIAL_URL,
        other => bail!("unknown mirror origin key '{other}' (use an http(s) URL or known alias)"),
    };
    Ok(resolved)
}

pub fn validate_origin_overrides(overrides: &BTreeMap<String, String>) -> Result<()> {
    for (upstream, target) in overrides {
        let _ = resolve_origin_key(upstream)?;
        validate_http_url(target)?;
    }
    Ok(())
}

pub fn apply_overrides(
    origins: &mut DriverOrigins,
    profile: Option<&MirrorProfile>,
    inline_overrides: &BTreeMap<String, String>,
) -> Result<()> {
    if let Some(profile) = profile {
        apply_policy_map(origins.global(), &profile.origins)?;
        for (addon_id, map) in &profile.addons {
            apply_policy_map(origins.for_addon(addon_id.clone()), map)?;
        }
    }
    apply_policy_map(origins.global(), inline_overrides)?;
    Ok(())
}

fn apply_policy_map(
    policy: &mut elemental::core::url::OriginPolicy,
    entries: &BTreeMap<String, String>,
) -> Result<()> {
    for (upstream, target) in entries {
        let canonical = resolve_origin_key(upstream)?;
        let normalized_target = target.trim().trim_end_matches('/').to_owned();
        validate_http_url(&normalized_target)?;
        policy
            .override_origin(canonical, normalized_target)
            .map_err(|error| anyhow::Error::new(elemental::driver::error::Error::from(error)))?;
    }
    Ok(())
}

fn validate_http_url(raw: &str) -> Result<()> {
    let trimmed = raw.trim();
    let parsed = reqwest::Url::parse(trimmed)
        .with_context(|| format!("invalid mirror target URL: {trimmed}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("mirror target URL must use http:// or https://: {trimmed}");
    }
    Ok(())
}

fn exe_mirrors_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.join(MIRRORS_DIR);
    dir.is_dir().then_some(dir)
}

fn load_dir(dir: &Path, into: &mut BTreeMap<String, MirrorProfile>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some(MIRROR_EXTENSION) {
            continue;
        }
        let Some(id) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
        else {
            continue;
        };
        let Ok(source) = fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(profile) = parse_profile(id.clone(), &source, path) {
            into.insert(id, profile);
        }
    }
}

fn parse_profile(id: String, source: &str, path: PathBuf) -> Result<MirrorProfile> {
    let raw: RawMirrorProfile = toml::from_str(source)
        .with_context(|| format!("failed to parse mirror profile: {}", path.display()))?;
    validate_origin_overrides(&raw.origins)?;
    for addon_overrides in raw.addons.values() {
        validate_origin_overrides(addon_overrides)?;
    }
    if raw.origins.is_empty() && raw.addons.is_empty() {
        bail!("mirror profile '{}' defines no origin overrides", id);
    }
    let name = raw
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| id.clone());
    Ok(MirrorProfile {
        id,
        name,
        origins: raw.origins,
        addons: raw.addons,
        path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_external_mirror_profile_with_aliases_and_urls() {
        let toml = r#"
name = "Community Mirror"

[origins]
"mojang.launcher_meta" = "https://mirror.example.org"
"mojang.libraries" = "https://mirror.example.org/maven/"
"https://maven.fabricmc.net" = "https://mirror.example.org/maven"

[addons.authlib-injector]
"authlib_injector" = "https://mirror.example.org/mirrors/authlib-injector"
"#;
        let profile = parse_profile(
            "community".to_owned(),
            toml,
            PathBuf::from("mirrors/community.toml"),
        )
        .unwrap();
        assert_eq!(profile.name, "Community Mirror");

        let mut origins = DriverOrigins::default();
        apply_overrides(&mut origins, Some(&profile), &BTreeMap::new()).unwrap();

        let vanilla = origins
            .policy_for(elemental::driver::descriptors::VANILLA_DRIVER)
            .resolve(
                VanillaOrigin::LauncherMeta,
                "mc/game/version_manifest_v2.json",
            )
            .unwrap();
        assert_eq!(
            vanilla,
            "https://mirror.example.org/mc/game/version_manifest_v2.json"
        );

        let addon = origins
            .policy_for_addon("authlib-injector")
            .resolve(AUTHLIB_INJECTOR_OFFICIAL_URL, "artifact/latest.json")
            .unwrap();
        assert_eq!(
            addon,
            "https://mirror.example.org/mirrors/authlib-injector/artifact/latest.json"
        );
    }

    #[test]
    fn rejects_empty_or_invalid_scheme_mirror_profiles() {
        let empty = r#"name = "Empty""#;
        assert!(parse_profile("empty".to_owned(), empty, PathBuf::from("empty.toml")).is_err());

        let bad_scheme = r#"
[origins]
"mojang.libraries" = "ftp://mirror.example.org/maven"
"#;
        assert!(parse_profile("bad".to_owned(), bad_scheme, PathBuf::from("bad.toml")).is_err());
    }
}
