//! User-data declarations name portable scopes. No server-side filesystem lookup is involved.
use crate::catalog::CatalogError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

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
    pub recommended: bool,
    pub bindings: Vec<Binding>,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Binding {
    pub id: String,
    pub status: String,
    pub platform: String,
    pub host_platform: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_version: Option<String>,
    pub runtime: String,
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
/// Conservative inclusion test for an existing approved binding. Patterns are
/// compared literally: accepting fewer known include patterns can only narrow
/// the selection; interpreting arbitrary glob equivalence is unnecessary.
pub fn within_scope(current: &Binding, original: &Binding) -> bool {
    let same_environment = current.id == original.id
        && current.status == original.status
        && current.platform == original.platform
        && current.host_platform == original.host_platform
        && current.format_id == original.format_id
        && current.runtime == original.runtime
        && current.mode == original.mode
        && (original.release_version.is_none()
            || current.release_version == original.release_version);
    same_environment
        && current.sources.iter().all(|s| {
            original.sources.iter().any(|o| {
                if o.id != s.id || o.path != s.path || o.root != s.root {
                    return false;
                }
                match (&s.selection, &o.selection) {
                    (Selection::File, Selection::File) => true,
                    (Selection::Files { files }, Selection::Files { files: prior }) => {
                        files.iter().all(|f| prior.contains(f))
                    }
                    (
                        Selection::Directory {
                            depth,
                            include,
                            exclude,
                        },
                        Selection::Directory {
                            depth: d,
                            include: i,
                            exclude: e,
                        },
                    ) => {
                        depth <= d
                            && include.iter().all(|x| i.contains(x))
                            && e.iter().all(|x| exclude.contains(x))
                    }
                    (
                        Selection::Ini {
                            encoding,
                            case,
                            properties,
                        },
                        Selection::Ini {
                            encoding: e,
                            case: c,
                            properties: p,
                        },
                    ) => {
                        encoding == e
                            && case == c
                            && properties.iter().all(|v| {
                                p.iter().any(|o| {
                                    v.section == o.section
                                        && v.key == o.key
                                        && (o.allowed_values.is_empty()
                                            || (!v.allowed_values.is_empty()
                                                && v.allowed_values
                                                    .iter()
                                                    .all(|x| o.allowed_values.contains(x))))
                                })
                            })
                    }
                    _ => false,
                }
            })
        })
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
            m.version == 1 && m.groups.len() <= 32,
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
                (1..=32).contains(&g.bindings.len())
                    && unique(g.bindings.iter().map(|b| b.id.as_str())),
                "Invalid or duplicate bindings",
            )?;
            let mut environments = Vec::<&Binding>::new();
            for b in &g.bindings {
                ensure(
                    !environments.iter().any(|v| {
                        v.platform == b.platform
                            && v.host_platform == b.host_platform
                            && v.runtime == b.runtime
                            && (v.release_version.is_none()
                                || b.release_version.is_none()
                                || v.release_version == b.release_version)
                    }),
                    "Ambiguous user data bindings",
                )?;
                environments.push(b);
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
        use app_depot_domain::recipe::platform;
        ensure(
            self.release_version.as_ref().is_none_or(|v| {
                !v.trim().is_empty() && v.len() <= 128 && !v.chars().any(char::is_control)
            }),
            "Invalid release version constraint",
        )?;
        ensure(
            slug(&self.id)
                && slug(&self.format_id)
                && matches!(self.status.as_str(), "candidate" | "approved"),
            "Invalid binding identity or status",
        )?;
        ensure(
            platform(&self.platform) && platform(&self.host_platform),
            "Unknown build or host platform",
        )?;
        let os = |s: &str| s.split('/').next() == Some("windows");
        ensure(
            match self.runtime.as_str() {
                "native" => self.platform.split('/').next() == self.host_platform.split('/').next(),
                "wine" => os(&self.platform) && !os(&self.host_platform),
                "proton" => os(&self.platform) && self.host_platform.starts_with("linux/"),
                _ => false,
            },
            "Incompatible build, host or execution runtime",
        )?;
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
                        self.platform.starts_with("linux/")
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
                        os(&self.platform) && s.path.contains('/')
                    }
                    "xdgData" | "xdgConfig" => {
                        self.platform.starts_with("linux/") && s.path.contains('/')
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

#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Refinement {
    pub group_id: String,
    pub binding_id: String,
    pub replacement: Option<Binding>,
}
pub fn refinements(v: &Value) -> Result<Vec<Refinement>> {
    ensure(
        serde_json::to_vec(v)?.len() <= 262144,
        "Release refinements exceed 256 KiB",
    )?;
    let entries: Vec<Refinement> = serde_json::from_value(v.clone())
        .map_err(|_| CatalogError::UserData("Invalid release binding refinement"))?;
    ensure(
        known_fields(v, &serde_json::to_value(&entries)?)
            && v.as_array()
                .is_some_and(|a| a.iter().all(|item| item.get("replacement").is_some())),
        "Unknown refinement field",
    )?;
    let mut ids = HashSet::new();
    ensure(entries.len() <= 32, "Too many release refinements")?;
    for e in &entries {
        ensure(
            slug(&e.group_id) && slug(&e.binding_id) && ids.insert((&e.group_id, &e.binding_id)),
            "Invalid or duplicate release refinement",
        )?;
        if let Some(b) = &e.replacement {
            ensure(
                b.id == e.binding_id,
                "Refinement cannot change binding identity",
            )?;
            b.validate()?;
        }
    }
    Ok(entries)
}
pub fn effective(app: &Value, release: &Value) -> Result<Manifest> {
    let Some(v) = app.pointer("/appDepot/userData") else {
        return Ok(Manifest {
            version: 1,
            groups: vec![],
        });
    };
    let mut m = Manifest::parse(v)?;
    if let Some(v) = release.pointer("/appDepot/userDataOverrides") {
        for e in refinements(v)? {
            let g = m
                .groups
                .iter_mut()
                .find(|g| g.id == e.group_id)
                .ok_or(CatalogError::UserData("Unknown refined group"))?;
            let i = g
                .bindings
                .iter()
                .position(|b| b.id == e.binding_id)
                .ok_or(CatalogError::UserData("Unknown refined binding"))?;
            if let Some(b) = e.replacement {
                g.bindings[i] = b;
            } else {
                g.bindings.remove(i);
            }
        }
        m.groups.retain(|g| !g.bindings.is_empty());
        return Manifest::parse(&serde_json::to_value(m)?);
    }
    Ok(m)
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
    fn automatic_scope_changes_require_provable_containment() {
        let base = serde_json::json!({"id":"native","formatId":"slot","status":"approved","platform":"linux/x86_64","hostPlatform":"linux/x86_64","runtime":"native","mode":"observed","sources":[{"id":"slot","root":"install","path":"Save","type":"directory","include":["*.sav","*.dat"],"exclude":["private.dat"],"depth":2}]});
        let binding = |v: &Value| serde_json::from_value::<Binding>(v.clone()).unwrap();
        let mut narrow = base.clone();
        narrow["sources"][0]["include"] = serde_json::json!(["*.sav"]);
        narrow["sources"][0]["depth"] = 1.into();
        assert!(within_scope(&binding(&narrow), &binding(&base)));
        assert!(!within_scope(&binding(&base), &binding(&narrow)));
        narrow["sources"][0]["exclude"] = serde_json::json!([]);
        assert!(!within_scope(&binding(&narrow), &binding(&base)));
    }
    #[test]
    fn tournament_recipes_restrict_inventory_to_verified_entries() {
        let source = |recipe: &str| {
            let recipe: Value = serde_json::from_str(recipe).unwrap();
            let manifest = Manifest::parse(&recipe["userData"]).unwrap();
            manifest.groups[0].bindings[0].sources[0].clone()
        };
        let ladder = source(include_str!(
            "../../../store/v4/recipes/org.oldunreal.unreal-tournament-goty.json"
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
            "../../../store/v4/recipes/org.oldunreal.unreal-tournament-2004-ece.json"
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
        let mut m = serde_json::json!({"version":1,"groups":[{"id":"story","category":"progress","recommended":true,"title":"Progress","bindings":[{"id":"native","formatId":"slot","status":"approved","platform":"linux/x86_64","hostPlatform":"linux/x86_64","runtime":"native","mode":"observed","sources":[{"id":"slot","root":"install","path":"Save/slot.bin","type":"file"}]}]}]});
        Manifest::parse(&m).unwrap();
        m["groups"][0]["bindings"][0]["sources"][0]["path"] = "../slot.bin".into();
        assert!(Manifest::parse(&m).is_err());
    }
}
