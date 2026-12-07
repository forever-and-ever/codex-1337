use crate::CONFIG_TOML_FILE;
use crate::ConfigLayerEntry;
use crate::ConfigLayerSource;
use crate::format_config_layer_source;
use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeSet;
use std::io;
use toml::Value as TomlValue;

const KEY: &str = "tool_gates";

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(try_from = "Vec<Gate>")]
#[schemars(transparent)]
pub struct ToolGates(Vec<Gate>);

impl ToolGates {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Only matching rules restrict admission. The caller supplies active, trusted skill names.
    pub fn allows(&self, server: &str, raw_method: &str, active: &BTreeSet<String>) -> bool {
        self.required_skills(server, raw_method)
            .is_none_or(|skills| !skills.is_disjoint(active))
    }

    pub fn required_skills(&self, server: &str, raw_method: &str) -> Option<&BTreeSet<String>> {
        self.0
            .iter()
            .find(|gate| gate.matches(server, raw_method))
            .map(|gate| gate.parts().2)
    }

    pub fn skill_names(&self) -> impl Iterator<Item = &str> {
        self.0
            .iter()
            .flat_map(|gate| gate.parts().2.iter().map(String::as_str))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
#[schemars(rename = "ToolGate")]
enum Gate {
    Exact {
        #[schemars(length(min = 1))]
        server: String,
        #[schemars(length(min = 1))]
        method: String,
        #[schemars(length(min = 1))]
        any_explicit_skill: BTreeSet<String>,
    },
    Prefix {
        #[schemars(length(min = 1))]
        server: String,
        #[schemars(regex(pattern = r"^.+\.$"))]
        method_prefix: String,
        #[schemars(length(min = 1))]
        any_explicit_skill: BTreeSet<String>,
    },
}

impl Gate {
    fn parts(&self) -> (&str, &str, &BTreeSet<String>) {
        match self {
            Self::Exact {
                server,
                method,
                any_explicit_skill,
            }
            | Self::Prefix {
                server,
                method_prefix: method,
                any_explicit_skill,
            } => (server, method, any_explicit_skill),
        }
    }

    fn matches(&self, server: &str, raw_method: &str) -> bool {
        let (own_server, method, _) = self.parts();
        own_server == server
            && match self {
                Self::Exact { .. } => raw_method == method,
                Self::Prefix { .. } => raw_method.starts_with(method),
            }
    }
}

impl TryFrom<Vec<Gate>> for ToolGates {
    type Error = String;

    fn try_from(gates: Vec<Gate>) -> Result<Self, Self::Error> {
        for (index, gate) in gates.iter().enumerate() {
            let (server, method, skills) = gate.parts();
            if !valid_name(server) || !valid_name(method) {
                return Err(format!(
                    "tool_gates[{index}] requires a nonblank server and method"
                ));
            }
            if matches!(gate, Gate::Prefix { .. })
                && !method.strip_suffix('.').is_some_and(valid_name)
            {
                return Err(format!(
                    "tool_gates[{index}].method_prefix must end in '.' after a nonblank prefix"
                ));
            }
            if skills.is_empty() || !skills.iter().all(|name| valid_name(name)) {
                return Err(format!(
                    "tool_gates[{index}].any_explicit_skill requires at least one nonblank skill name"
                ));
            }
            for other in &gates[..index] {
                let (other_server, other_method, _) = other.parts();
                if gate.matches(other_server, other_method) || other.matches(server, method) {
                    return Err(format!(
                        "overlapping tool_gates for server {server:?}: {other_method:?} and {method:?}"
                    ));
                }
            }
        }
        Ok(Self(gates))
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.trim() == name && !name.chars().any(char::is_control)
}

pub(crate) fn validate_layer(layer: &ConfigLayerEntry) -> io::Result<()> {
    let Some(value) = layer.config.get(KEY) else {
        return Ok(());
    };
    let source = || format_config_layer_source(&layer.name, CONFIG_TOML_FILE);
    match layer.name {
        ConfigLayerSource::Project { .. } | ConfigLayerSource::SessionFlags => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("tool_gates cannot be set in {}", source()),
            ));
        }
        ConfigLayerSource::PackagedDefaults { .. }
        | ConfigLayerSource::Mdm { .. }
        | ConfigLayerSource::System { .. }
        | ConfigLayerSource::EnterpriseManaged { .. }
        | ConfigLayerSource::User { .. }
        | ConfigLayerSource::LegacyManagedConfigTomlFromFile { .. }
        | ConfigLayerSource::LegacyManagedConfigTomlFromMdm => {}
    }
    if !value.is_array() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("tool_gates must be an array in {}", source()),
        ));
    }
    Ok(())
}

pub(crate) fn compose<'a>(
    merged: &mut TomlValue,
    layers: impl IntoIterator<Item = &'a ConfigLayerEntry>,
) {
    let Some(slot) = merged.get_mut(KEY) else {
        return;
    };
    // The layers have passed validate_layer. Unlike ordinary array settings,
    // one trusted source cannot erase gates from another.
    *slot = TomlValue::Array(
        layers
            .into_iter()
            .filter_map(|layer| layer.config.get(KEY)?.as_array())
            .flatten()
            .cloned()
            .collect(),
    );
}

#[cfg(test)]
#[path = "tool_gates_tests.rs"]
mod tests;
