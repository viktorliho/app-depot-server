//! User-data declarations name portable scopes. No server-side filesystem lookup is involved.
use crate::catalog::CatalogError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

type Result<T> = std::result::Result<T, CatalogError>;
fn ensure(ok: bool, reason: &'static str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(CatalogError::UserData(reason))
    }
}
pub fn slug(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
fn portable(s: &str) -> bool {
    app_depot_domain::recipe::path(s)
        && s.is_ascii()
        && s.split('/').all(|p| {
            let stem = p.split('.').next().unwrap_or("").to_ascii_uppercase();
            !p.ends_with(['.', ' '])
                && p.len() <= 128
                && !p.contains(['*', '?', '"', '<', '>', '|'])
                && !matches!(
                    stem.as_str(),
                    "CON" | "AUX" | "NUL" | "PRN" | "CONIN$" | "CONOUT$"
                )
                && !(stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.as_bytes()[3].is_ascii_digit())
        })
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u8,
    pub groups: Vec<Group>,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub category: String,
    pub sources: Vec<MappedSource>,
}
#[derive(Clone, Deserialize, Serialize)]
pub struct MappedSource {
    pub id: String,
    pub locations: BTreeMap<String, Location>,
    #[serde(flatten)]
    pub selection: Selection,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub root: String,
    pub path: String,
}
impl Group {
    pub fn mapping(&self, target: &str) -> Option<Binding> {
        let os = target.split('/').next()?;
        let sources = self
            .sources
            .iter()
            .map(|s| {
                let location = s.locations.get(os)?;
                Some(Source {
                    id: s.id.clone(),
                    root: location.root.clone(),
                    path: location.path.clone(),
                    selection: s.selection.clone(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let managed = sources.iter().all(|s| s.root == "managedAppData");
        Some(Binding {
            id: os.into(),
            status: "approved".into(),
            platform: target.into(),
            format_id: "data".into(),
            mode: if managed { "managed" } else { "observed" }.into(),
            sources,
        })
    }
}
/// Concrete inventory scope used by synchronization; never authored independently.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Binding {
    pub id: String,
    pub status: String,
    pub platform: String,
    pub format_id: String,
    pub mode: String,
    pub sources: Vec<Source>,
}
#[derive(Clone, Deserialize, Serialize)]
pub struct Source {
    pub id: String,
    pub root: String,
    pub path: String,
    #[serde(flatten)]
    pub selection: Selection,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum Selection {
    #[serde(rename = "file")]
    File,
    #[serde(rename = "files")]
    Files { files: Vec<String> },
    #[serde(rename = "directory")]
    Directory {
        depth: u8,
        include: Vec<String>,
        exclude: Vec<String>,
    },
    #[serde(rename = "iniProperties/1")]
    Ini {
        encoding: String,
        case: String,
        properties: Vec<Property>,
    },
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Property {
    pub section: String,
    pub key: String,
    #[serde(default)]
    pub allowed_values: Vec<String>,
}
fn unique<'a>(values: impl Iterator<Item = &'a str>) -> bool {
    let mut names = HashSet::new();
    values
        .into_iter()
        .all(|v| names.insert(v.to_ascii_lowercase()))
}
fn known_fields(input: &Value, parsed: &Value) -> bool {
    match input {
        Value::Object(obj) => obj
            .iter()
            .all(|(key, item)| parsed.get(key).is_some_and(|p| known_fields(item, p))),
        Value::Array(items) => parsed.as_array().is_some_and(|v| {
            v.len() == items.len() && items.iter().zip(v).all(|(a, b)| known_fields(a, b))
        }),
        _ => true,
    }
}
impl Manifest {
    pub fn parse(value: &Value) -> Result<Self> {
        ensure(
            serde_json::to_vec(value)?.len() <= 262144,
            "User data declaration exceeds 256 KiB",
        )?;
        let m: Self = serde_json::from_value(value.clone())
            .map_err(|_| CatalogError::UserData("Invalid user data manifest fields"))?;
        ensure(
            known_fields(value, &serde_json::to_value(&m)?),
            "Unknown user data declaration field",
        )?;
        ensure(
            m.version == 2 && m.groups.len() <= 32,
            "Unsupported user data version or group count",
        )?;
        ensure(
            unique(m.groups.iter().map(|g| g.id.as_str())),
            "Duplicate user data group",
        )?;
        for g in &m.groups {
            ensure(
                slug(&g.id)
                    && !g.title.trim().is_empty()
                    && g.title.len() <= 128
                    && g.description.len() <= 2048,
                "Invalid group identifier, title or description",
            )?;
            ensure(
                matches!(
                    g.category.as_str(),
                    "progress" | "controls" | "preferences" | "custom"
                ),
                "Unknown user data category",
            )?;
            ensure(
                (1..=32).contains(&g.sources.len())
                    && unique(g.sources.iter().map(|s| s.id.as_str())),
                "Invalid or duplicate logical sources",
            )?;
            let targets = &g.sources[0].locations;
            ensure(
                !targets.is_empty()
                    && targets
                        .keys()
                        .all(|os| matches!(os.as_str(), "linux" | "windows")),
                "Unknown or missing target OS",
            )?;
            ensure(
                g.sources
                    .iter()
                    .all(|s| s.locations.keys().eq(targets.keys())),
                "Each supported target must map the complete group",
            )?;
            for os in targets.keys() {
                let b = g
                    .mapping(os)
                    .ok_or(CatalogError::UserData("Incomplete target mapping"))?;
                b.validate()?;
                for source in &b.sources {
                    if let Selection::Ini { properties, .. } = &source.selection {
                        ensure(
                            properties.iter().all(|p| {
                                !(g.category == "controls"
                                    || p.section.eq_ignore_ascii_case("Engine.Input"))
                                    || !p.allowed_values.is_empty()
                            }),
                            "Control properties require an explicit value allowlist",
                        )?;
                    }
                }
            }
        }
        Ok(m)
    }
}
impl Binding {
    fn validate(&self) -> Result<()> {
        ensure(
            matches!(self.mode.as_str(), "managed" | "observed"),
            "Unknown user data mode",
        )?;
        ensure(
            (1..=32).contains(&self.sources.len())
                && unique(self.sources.iter().map(|s| s.id.as_str())),
            "Invalid sources or duplicate source IDs",
        )?;
        let mut paths = Vec::<(&str, String)>::new();
        for s in &self.sources {
            ensure(
                slug(&s.id) && portable(&s.path),
                "Unsafe user data source path or ID",
            )?;
            ensure(
                match s.root.as_str() {
                    "managedAppData" => self.mode == "managed",
                    _ if self.mode == "managed" => false,
                    "install" => true,
                    "gameHome" => {
                        self.platform.split('/').next() == Some("linux")
                            && s.path.contains('/')
                            && !matches!(
                                s.path.split('/').next(),
                                Some(
                                    ".ssh"
                                        | ".gnupg"
                                        | ".config"
                                        | ".local"
                                        | ".aws"
                                        | ".kube"
                                        | ".mozilla"
                                        | ".password-store"
                                )
                            )
                    }
                    "winDocuments" | "winLocalAppData" | "winRoamingAppData" | "winSavedGames" => {
                        self.platform.split('/').next() == Some("windows") && s.path.contains('/')
                    }
                    "xdgData" | "xdgConfig" => {
                        self.platform.split('/').next() == Some("linux") && s.path.contains('/')
                    }
                    "macApplicationSupport" => {
                        self.platform.starts_with("macos/") && s.path.contains('/')
                    }
                    _ => false,
                },
                "Unsupported root, mode or application scope",
            )?;
            let path = s.path.to_ascii_lowercase();
            for (root, other) in &paths {
                ensure(
                    *root != s.root
                        || !(other == &path
                            || other.starts_with(&(path.clone() + "/"))
                            || path.starts_with(&(other.clone() + "/"))),
                    "Overlapping user data source paths",
                )?;
            }
            paths.push((&s.root, path));
            match &s.selection {
                Selection::File => (),
                Selection::Files { files } => ensure(
                    (1..=256).contains(&files.len())
                        && unique(files.iter().map(String::as_str))
                        && files.iter().all(|f| portable(f)),
                    "Invalid explicit file selection",
                )?,
                Selection::Directory {
                    depth,
                    include,
                    exclude,
                } => ensure(
                    *depth <= 8
                        && !include.is_empty()
                        && include.len() + exclude.len() <= 32
                        && include.iter().chain(exclude).all(|p| valid_pattern(p)),
                    "Invalid directory depth or basename pattern",
                )?,
                Selection::Ini {
                    encoding,
                    case,
                    properties,
                } => {
                    ensure(
                        encoding == "utf8-bom-optional"
                            && matches!(case.as_str(), "exact" | "ascii-insensitive")
                            && (1..=128).contains(&properties.len()),
                        "Unsupported INI dialect or property count",
                    )?;
                    let mut keys = HashSet::new();
                    for p in properties {
                        let name_ok = |s: &str| {
                            !s.is_empty()
                                && s.len() <= 128
                                && s.bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"._-[]".contains(&b))
                        };
                        ensure(
                            name_ok(&p.section) && name_ok(&p.key),
                            "Invalid INI section or key",
                        )?;
                        let pair = if case == "exact" {
                            (p.section.clone(), p.key.clone())
                        } else {
                            (p.section.to_ascii_lowercase(), p.key.to_ascii_lowercase())
                        };
                        ensure(
                            keys.insert(pair)
                                && p.allowed_values.len() <= 64
                                && p.allowed_values
                                    .iter()
                                    .all(|s| s.len() <= 1024 && !s.chars().any(char::is_control)),
                            "Duplicate INI property or invalid value constraints",
                        )?;
                    }
                }
            }
        }
        Ok(())
    }
}
fn valid_pattern(s: &str) -> bool {
    let pattern = s.replace("{digits}", "0");
    !s.is_empty()
        && s.len() <= 128
        && pattern
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-*? ".contains(&b))
        && !matches!(s, "." | "..")
}

fn basename_matches(pattern: &str, name: &str) -> bool {
    // Dynamic programming bounds even alternating '*' and '?' to O(pattern * name).
    let mut matched = vec![false; name.len() + 1];
    matched[0] = true;
    let mut p = pattern.as_bytes();
    while !p.is_empty() {
        let mut next = vec![false; matched.len()];
        let digits = p.starts_with(b"{digits}");
        for i in 0..matched.len() {
            next[i] = match p[0] {
                b'*' => matched[i] || i > 0 && next[i - 1],
                b'?' => i > 0 && matched[i - 1],
                _ if digits => {
                    i > 0
                        && name.as_bytes()[i - 1].is_ascii_digit()
                        && (matched[i - 1] || next[i - 1])
                }
                ch => i > 0 && matched[i - 1] && name.as_bytes()[i - 1] == ch,
            };
        }
        matched = next;
        p = &p[if digits { 8 } else { 1 }..];
    }
    matched[name.len()]
}

impl Source {
    pub fn permits_entry(&self, key: &str) -> bool {
        match &self.selection {
            Selection::Ini { properties, .. } => properties
                .iter()
                .any(|p| key == format!("{}/{}", p.section, p.key)),
            _ if !portable(key) => false,
            Selection::File => key == "file",
            Selection::Files { files } => files.iter().any(|f| f == key),
            Selection::Directory {
                depth,
                include,
                exclude,
            } => {
                let parts: Vec<_> = key.split('/').collect();
                let name = parts.last().unwrap();
                parts.len() <= 1 + usize::from(*depth)
                    && include.iter().any(|p| basename_matches(p, name))
                    && !exclude.iter().any(|p| basename_matches(p, name))
            }
        }
    }
    pub fn permits_bytes(&self, key: &str, bytes: &[u8]) -> bool {
        if let Selection::Ini { properties, .. } = &self.selection {
            let Ok(text) = std::str::from_utf8(bytes) else {
                return false;
            };
            return bytes.len() <= 4096
                && !text.chars().any(char::is_control)
                && properties.iter().any(|p| {
                    key == format!("{}/{}", p.section, p.key)
                        && (p.allowed_values.is_empty()
                            || p.allowed_values.iter().any(|v| v == text))
                });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tournament_recipes_restrict_inventory_to_verified_entries() {
        let source = |recipe: &str| {
            let recipe: Value = serde_json::from_str(recipe).unwrap();
            let manifest = Manifest::parse(&recipe["userData"]).unwrap();
            manifest.groups[0].mapping("linux/x86_64").unwrap().sources[0].clone()
        };
        let ladder = source(include_str!(
            "../../../store/v5/recipes/org.oldunreal.unreal-tournament-goty.json"
        ));
        for slot in 0..5 {
            assert!(ladder.permits_entry(&format!("UTMenu.SlotWindow/Saves[{slot}]")));
        }
        for key in [
            "UTMenu.SlotWindow/Saves[5]",
            "Engine.Input/Space",
            "User.ini",
        ] {
            assert!(!ladder.permits_entry(key));
        }
        let profile = source(include_str!(
            "../../../store/v5/recipes/org.oldunreal.unreal-tournament-2004-ece.json"
        ));
        assert!(profile.permits_entry("SP_Fixture.uvx"));
        for key in [
            "other.uvx",
            "SP_Test.ini",
            "sub/SP_Test.uvx",
            "../SP_Test.uvx",
        ] {
            assert!(!profile.permits_entry(key));
        }
    }
    #[test]
    fn observed_file_contract() {
        let mut m = serde_json::json!({"version":2,"groups":[{"id":"story","category":"progress","title":"Progress","sources":[{"id":"slot","locations":{"windows":{"root":"install","path":"Save/slot.bin"},"linux":{"root":"gameHome","path":".story/slot.bin"}},"type":"file"}]}]});
        let manifest = Manifest::parse(&m).unwrap();
        let group = &manifest.groups[0];
        assert_eq!(
            group.mapping("windows/x86").unwrap().sources[0].path,
            "Save/slot.bin"
        );
        assert_eq!(group.mapping("linux/x86_64").unwrap().sources[0].id, "slot");
        assert!(group.mapping("macos/aarch64").is_none());
        m["groups"][0]["sources"][0]["locations"]["linux"]["path"] = "../slot.bin".into();
        assert!(Manifest::parse(&m).is_err());
    }
}
