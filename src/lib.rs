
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
    use std::path::PathBuf;

    fn api() -> Api {
        Api::from_host(std::ptr::null(), EmbedPlugin::ID, true)
    }

    fn fixture() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/onnx-tiny")
    }

    fn copy_dir(src: &std::path::Path, dst: &std::path::Path) {
        std::fs::create_dir_all(dst).unwrap();
        for e in std::fs::read_dir(src).unwrap().flatten() {
            let p = e.path();
            let q = dst.join(e.file_name());
            if p.is_dir() { copy_dir(&p, &q); } else { std::fs::copy(&p, &q).unwrap(); }
        }
    }

    #[test]
    fn valid_worker_contract() {
        assert_eq!(EmbedPlugin::ID, "dev.qxb3.tarpi-tract-embed");
    }

    #[test]
    #[ignore = "requires a GPU/WebGPU driver"]
    fn gpu_smoke() {
        let mut p = EmbedPlugin::new();
        let mut a = api();
        let path = fixture().to_string_lossy().into_owned();
        let val = p.worker(&mut a, "embedding.validate", json!({"model_path": path, "device": "gpu", "runtime": "tract"})).unwrap();
        let dims = val["dims"].as_u64().unwrap() as usize;
        let out = p.worker(&mut a, "embedding.embed", json!({
            "model_path": path, "device": "gpu", "runtime": "tract",
            "texts": [{"text":"gpu smoke hello"}, {"text":"gpu smoke world"}]
        })).unwrap_or_else(|e| panic!("GPU smoke (tract) failed: {e}"));
        let vecs = out["vectors"].as_array().unwrap();
        assert_eq!(vecs.len(), 2);
        for v in vecs {
            let vals: Vec<f32> = v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap() as f32).collect();
            assert_eq!(vals.len(), dims);
            assert!(vals.iter().all(|x| x.is_finite()), "gpu output finite");
        }
    }

    #[test]
    fn validate_embed_concurrent_missing_corrupt_and_invalidation() {
        let mut p = EmbedPlugin::new();
        let mut a = api();
        let path = fixture().to_string_lossy().into_owned();
        let val = p.worker(&mut a, "embedding.validate", json!({"model_path": path, "device": "cpu", "runtime": "tract"})).unwrap();
        let dims = val["dims"].as_u64().unwrap() as usize;
        assert!(dims > 0, "{val}");
        assert_eq!(val["model_identity"].as_str().unwrap().contains("tract"), true);
        // GPU validation only inspects metadata and reports dimensions too.
        let gpu = p.worker(&mut a, "embedding.validate", json!({"model_path": path, "device": "gpu", "runtime": "tract"})).unwrap();
        assert_eq!(gpu["dims"].as_u64().unwrap() as usize, dims);
        let embed = p.worker(&mut a, "embedding.embed", json!({
            "model_path": path, "device": "cpu", "runtime": "tract",
            "texts": [{"text":"hello world"}, {"text":"hello world"}, {"text":"other text"}]
        })).unwrap();
        let vecs = embed["vectors"].as_array().unwrap();
        assert_eq!(vecs.len(), 3);
        assert_eq!(vecs[0].as_array().unwrap().len(), dims);
        assert_eq!(vecs[0], vecs[1], "deterministic identical input");
        for v in vecs {
            let vals: Vec<f32> = v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap() as f32).collect();
            assert!(vals.iter().all(|x| x.is_finite()), "finite vectors");
        }
        // Concurrent embeddings share the model cache safely.
        let threads: Vec<_> = (0..4).map(|i| {
            let path = path.clone();
            std::thread::spawn(move || {
                let mut p = EmbedPlugin::new();
                let mut a = api();
                let out = p.worker(&mut a, "embedding.embed", json!({
                    "model_path": path, "device": "cpu", "runtime": "tract",
                    "texts": [{"text": format!("concurrent {i}")}]
                })).unwrap();
                out["vectors"][0].as_array().unwrap().len()
            })
        }).collect();
        for t in threads { assert_eq!(t.join().unwrap(), dims); }
        // Missing and corrupt model paths fail clearly.
        let missing = p.worker(&mut a, "embedding.validate", json!({"model_path": "/definitely/missing-onnx-dir", "device": "cpu"}));
        assert!(missing.is_err());
        let tmp = std::env::temp_dir().join(format!("tarpi-tract-onnx-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        copy_dir(&fixture(), &tmp);
        let tpath = tmp.to_string_lossy().into_owned();
        let v1 = p.worker(&mut a, "embedding.resolve", json!({"model_path": tpath, "device": "cpu", "runtime": "tract"})).unwrap();
        assert!(v1["model_identity"].as_str().unwrap().starts_with("onnx:tract:"));
        std::fs::write(tmp.join("onnx/model.onnx"), b"not an onnx model").unwrap();
        let bad_validate = p.worker(&mut a, "embedding.validate", json!({"model_path": tpath, "device": "cpu"}));
        // Metadata validate succeeds for a syntactically present model; resolve/embed must not reuse the stale cached handle.
        let _ = bad_validate;
        // Wait past the metadata refresh TTL so the changed file is re-statted.
        std::thread::sleep(std::time::Duration::from_millis(2100));
        let bad = p.worker(&mut a, "embedding.resolve", json!({
            "model_path": tpath, "device": "cpu", "runtime": "tract"
        }));
        // A changed size/stamp invalidates the handle cache; either resolve or a
        // subsequent embed must fail on the corrupt model.
        let bad = match bad {
            Err(e) => Err(e),
            Ok(_) => p.worker(&mut a, "embedding.embed", json!({
                "model_path": tpath, "device": "cpu", "runtime": "tract", "texts": [{"text":"x"}]
            })),
        };
        assert!(bad.is_err(), "changed/corrupt model must invalidate cached handle");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
