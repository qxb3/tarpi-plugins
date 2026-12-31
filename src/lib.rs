mod m2v_runtime;

use serde_json::{json, Value};
use tarpi_plugin::*;

struct M2vPlugin;

impl Plugin for M2vPlugin {
    const ID: &'static str = "dev.qxb3.tarpi-m2v-embed";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self { Self }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        api.register(Registration::EmbeddingProvider(EmbeddingProviderRegistration {
            kind: "local_m2v".into(),
            runtime: String::new(),
            label: "LocalM2v".into(),
            description: "Local Model2Vec .m2v embedding provider".into(),
            fields: vec![],
            capabilities: EmbeddingProviderCapabilities {
                cpu: true,
                gpu: false,
                devices: vec!["cpu".into()],
                device_choice: false,
            },
            implementation: env!("CARGO_PKG_VERSION").into(),
        }));
        Ok(())
    }

    fn worker(&mut self, api: &mut Api, op: &str, input: Value) -> PluginResult<Value> {
        match op {
            "embedding.validate" => {
                let path = input.get("model_path").and_then(|v| v.as_str()).unwrap_or("");
                let info = m2v_runtime::validate(path)?;
                Ok(json!({
                    "dims": info.dims,
                    "size": info.size,
                    "model_identity": format!("m2v:{}:{}", path, info.size),
                }))
            }
            "embedding.resolve" => {
                let path = input.get("model_path").and_then(|v| v.as_str()).unwrap_or("");
                let handle = m2v_runtime::resolve(path)?;
                Ok(json!({
                    "model_identity": format!("m2v:{:x}", handle.version()),
                }))
            }
            "embedding.embed" => {
                let path = input.get("model_path").and_then(|v| v.as_str()).unwrap_or("");
                let texts: Vec<String> = input
                    .get("texts")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|t| t.get("text").and_then(|x| x.as_str()).map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let handle = m2v_runtime::resolve(path)?;
                let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
                let vectors = handle.embed_vecs(&refs);
                let dims = vectors.first().map(|v| v.len()).unwrap_or(0);
                Ok(json!({
                    "vectors": vectors,
                    "dims": dims,
                    "model_identity": format!("m2v:{:x}", handle.version()),
                }))
            }
            other => Err(format!("dev.qxb3.tarpi-m2v-embed does not implement worker op `{other}`")),
        }
    }
}

export!(M2vPlugin);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn id_matches_manifest() {
        assert_eq!(M2vPlugin::ID, "dev.qxb3.tarpi-m2v-embed");
    }
}
