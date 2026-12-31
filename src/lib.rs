
mod onnx;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OnnxDevice {
    Cpu,
    Gpu,
}

impl OnnxDevice {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "gpu" => OnnxDevice::Gpu,
            _ => OnnxDevice::Cpu,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            OnnxDevice::Cpu => "CPU",
            OnnxDevice::Gpu => "GPU",
        }
    }
    pub fn wire(self) -> &'static str {
        match self {
            OnnxDevice::Cpu => "cpu",
            OnnxDevice::Gpu => "gpu",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OnnxRuntime {
    Tract,
    Ort,
}

impl OnnxRuntime {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "ort" | "onnx" | "onnxruntime" => OnnxRuntime::Ort,
            _ => OnnxRuntime::Tract,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            OnnxRuntime::Tract => "Tract",
            OnnxRuntime::Ort => "ONNX Runtime",
        }
    }
    pub fn supported(self) -> bool {
        match self {
            OnnxRuntime::Tract => cfg!(feature = "tract"),
            OnnxRuntime::Ort => cfg!(feature = "onnx"),
        }
    }
    pub fn gpu_supported(self) -> bool {
        match self {
            OnnxRuntime::Tract => cfg!(feature = "tract"),
            OnnxRuntime::Ort => cfg!(feature = "onnx") && cfg!(ort_webgpu),
        }
    }
}

pub fn expand_path(raw: &str) -> std::path::PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from(trimmed));
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    if cfg!(windows) {
        if let Some(rest) = trimmed.strip_prefix("~\\") {
            if let Some(home) = dirs::home_dir() {
                return home.join(rest);
            }
        }
    }
    std::path::PathBuf::from(trimmed)
}


use serde_json::{json, Value};
use tarpi_plugin::*;

struct EmbedPlugin;

impl EmbedPlugin {
    fn runtime(&self) -> OnnxRuntime {
        OnnxRuntime::Tract
    }
}

impl Plugin for EmbedPlugin {
    const ID: &'static str = "dev.qxb3.tarpi-tract-embed";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self {
        Self
    }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        api.register(Registration::EmbeddingProvider(EmbeddingProviderRegistration {
            kind: "local_onnx".into(),
            runtime: "tract".into(),
            label: "tract ONNX runtime".into(),
            description: "Local ONNX embedding runtime (tract)".into(),
            fields: vec![],
            capabilities: EmbeddingProviderCapabilities {
                cpu: true,
                gpu: true,
                devices: vec!["cpu".into(), "gpu".into()],
                device_choice: true,
            },
            implementation: format!("{}-{}", env!("CARGO_PKG_VERSION"), "tract"),
        }));
        Ok(())
    }

    fn worker(&mut self, api: &mut Api, op: &str, input: Value) -> PluginResult<Value> {
        match op {
            "embedding.validate" => {
                let path = input.get("model_path").and_then(|v| v.as_str()).unwrap_or("");
                let device = OnnxDevice::parse(input.get("device").and_then(|v| v.as_str()).unwrap_or("cpu"));
                let info = onnx::validate(path, device, self.runtime()).map_err(|e| {
                    let _ = api;
                    e
                })?;
                Ok(json!({
                    "dims": info.dims,
                    "size": info.size,
                    "model_identity": format!("onnx:tract:{}:{}:{}", device.wire(), path, info.size),
                }))
            }
            "embedding.resolve" => {
                let path = input.get("model_path").and_then(|v| v.as_str()).unwrap_or("");
                let device = OnnxDevice::parse(input.get("device").and_then(|v| v.as_str()).unwrap_or("cpu"));
                let handle = onnx::resolve(path, device, self.runtime())?;
                Ok(json!({
                    "model_identity": format!("onnx:tract:{:x}", handle.version()),
                }))
            }
            "embedding.embed" => {
                let path = input.get("model_path").and_then(|v| v.as_str()).unwrap_or("");
                let device = OnnxDevice::parse(input.get("device").and_then(|v| v.as_str()).unwrap_or("cpu"));
                let texts: Vec<String> = input
                    .get("texts")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|t| t.get("text").and_then(|x| x.as_str()).map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let handle = onnx::resolve(path, device, self.runtime())?;
                let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
                let vectors = handle.embed_vecs(&refs)?;
                let dims = vectors.first().map(|v| v.len()).unwrap_or(0);
                Ok(json!({
                    "vectors": vectors,
                    "dims": dims,
                    "model_identity": format!("onnx:tract:{:x}", handle.version()),
                }))
            }
            other => Err(format!("dev.qxb3.tarpi-tract-embed does not implement worker op `{other}`")),
        }
    }

    fn deactivate(&mut self, _api: &mut Api) -> PluginResult<()> {
        Ok(())
    }
}

export!(EmbedPlugin);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_worker_contract() {
        assert_eq!(EmbedPlugin::ID, "dev.qxb3.tarpi-tract-embed");
    }
}
