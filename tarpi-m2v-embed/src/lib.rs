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

    fn api() -> Api { Api::from_host(std::ptr::null(), M2vPlugin::ID, true) }

    fn write_model(path: &std::path::Path) {
        use m2v::format::{fnv1a_64, VocabSlot, FLAG_LOWERCASE, FLAG_WORDPIECE, MAGIC, VERSION_V1};
        let vocab = ["hello", "world"];
        let dims = 256usize;
        let cap = 4usize;
        let mut strings = Vec::new();
        let mut slots = vec![VocabSlot { hash: 0, str_offset: 0, str_len: 0, token_id: 0 }; cap];
        for (tid, tok) in vocab.iter().enumerate() {
            let off = strings.len() as u32;
            strings.extend_from_slice(tok.as_bytes());
            let h = fnv1a_64(tok.as_bytes());
            let mut i = (h as usize) & (cap - 1);
            while slots[i].hash != 0 { i = (i + 1) & (cap - 1); }
            slots[i] = VocabSlot { hash: h, str_offset: off, str_len: tok.len() as u16, token_id: tid as u16 };
        }
        let vo = 64u64;
        let so = vo + (cap * 16) as u64;
        let sco = (so + strings.len() as u64 + 3) & !3;
        let wo = (sco + (vocab.len() * 4) as u64 + 31) & !31;
        let mut buf = vec![0u8; wo as usize + vocab.len() * dims];
        for (i, s) in slots.iter().enumerate() {
            let o = 64 + i * 16;
            buf[o..o + 8].copy_from_slice(&s.hash.to_le_bytes());
            buf[o + 8..o + 12].copy_from_slice(&s.str_offset.to_le_bytes());
            buf[o + 12..o + 14].copy_from_slice(&s.str_len.to_le_bytes());
            buf[o + 14..o + 16].copy_from_slice(&s.token_id.to_le_bytes());
        }
        buf[so as usize..so as usize + strings.len()].copy_from_slice(&strings);
        for i in 0..vocab.len() {
            buf[sco as usize + i * 4..sco as usize + i * 4 + 4].copy_from_slice(&1.0f32.to_le_bytes());
            buf[wo as usize + i * dims] = 50;
        }
        let crc = crc32fast::hash(&buf[64..]);
        let flags = FLAG_LOWERCASE | FLAG_WORDPIECE;
        let mut hdr = Vec::new();
        hdr.extend_from_slice(&MAGIC);
        hdr.extend_from_slice(&VERSION_V1.to_le_bytes());
        hdr.extend_from_slice(&flags.to_le_bytes());
        hdr.extend_from_slice(&(dims as u32).to_le_bytes());
        hdr.extend_from_slice(&(vocab.len() as u32).to_le_bytes());
        hdr.extend_from_slice(&(cap as u32).to_le_bytes());
        hdr.extend_from_slice(&u32::MAX.to_le_bytes());
        hdr.extend_from_slice(&crc.to_le_bytes());
        hdr.extend_from_slice(&vo.to_le_bytes());
        hdr.extend_from_slice(&so.to_le_bytes());
        hdr.extend_from_slice(&sco.to_le_bytes());
        hdr.extend_from_slice(&wo.to_le_bytes());
        buf[..64].copy_from_slice(&hdr);
        std::fs::write(path, buf).unwrap();
    }

    #[test]
    fn id_matches_manifest() {
        assert_eq!(M2vPlugin::ID, "dev.qxb3.tarpi-m2v-embed");
    }

    #[test]
    fn validate_embed_concurrent_missing_corrupt_and_invalidation() {
        let dir = std::env::temp_dir().join(format!("tarpi-m2v-plugin-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("tiny.m2v");
        write_model(&model);
        let path = model.to_string_lossy().into_owned();
        let mut p = M2vPlugin::new();
        let mut a = api();
        let val = p.worker(&mut a, "embedding.validate", json!({"model_path": path})).unwrap();
        assert_eq!(val["dims"], 256);
        let emb = p.worker(&mut a, "embedding.embed", json!({"model_path": path, "texts":[{"text":"hello world"},{"text":"hello world"}]})).unwrap();
        let vecs = emb["vectors"].as_array().unwrap();
        assert_eq!(vecs.len(), 2);
        assert_eq!(vecs[0].as_array().unwrap().len(), 256);
        assert_eq!(vecs[0], vecs[1]);
        let model_clone = path.clone();
        let threads: Vec<_> = (0..4).map(|_| {
            let path = model_clone.clone();
            std::thread::spawn(move || {
                let mut p = M2vPlugin::new();
                let mut a = api();
                let out = p.worker(&mut a, "embedding.embed", json!({"model_path": path, "texts":[{"text":"hello"}]})).unwrap();
                out["vectors"][0].as_array().unwrap().len()
            })
        }).collect();
        for t in threads { assert_eq!(t.join().unwrap(), 256); }
        assert!(p.worker(&mut a, "embedding.validate", json!({"model_path": "/definitely/missing.m2v"})).is_err());
        let corrupt = dir.join("bad.m2v");
        std::fs::write(&corrupt, b"not a model").unwrap();
        assert!(p.worker(&mut a, "embedding.validate", json!({"model_path": corrupt})).is_err());
        let v1 = p.worker(&mut a, "embedding.resolve", json!({"model_path": path})).unwrap();
        std::fs::write(&model, b"corrupt replacement").unwrap();
        // Validation notices the changed file stamp and evicts stale handles immediately.
        assert!(p.worker(&mut a, "embedding.validate", json!({"model_path": path})).is_err());
        assert!(p.worker(&mut a, "embedding.resolve", json!({"model_path": path})).is_err());
        write_model(&model);
        let v2 = p.worker(&mut a, "embedding.resolve", json!({"model_path": path})).unwrap();
        assert_ne!(v1["model_identity"], v2["model_identity"], "replaced file changes handle version");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
