//! Qué modelos entiende la versión de llama.cpp que lleva Nova.
//!
//! llama.cpp no ofrece estas listas, así que se copian de su código. La prueba
//! de abajo falla si dejan de coincidir al actualizar `llama-cpp-2`, y escribe
//! las listas nuevas.

/// `general.architecture`, de `llama-arch.cpp`.
#[rustfmt::skip]
pub const ARCHITECTURES: &[&str] = &[
    "afmoe", "aion", "apertus", "arcee", "arctic", "arwkv7", "baichuan", "bailingmoe", "bailingmoe2",
    "bailingmoe3", "beam", "bert", "bienenelfe1", "bitnet", "bloom", "chameleon", "chatglm", "clef",
    "clef-omni", "clef2", "clip", "clover_moe", "codeshell", "cogvlm", "cohere2", "cohere2moe", "cohere_asr_v2",
    "command-r", "dbrx", "deci", "deepseek", "deepseek2", "deepseek2-ocr", "deepseek32", "deepseek4",
    "deepseek41", "dflash", "domynedge", "dots1", "dots3note", "dream", "eagle3", "ergo", "ernie4_5",
    "ernie4_5-moe", "eurobert", "exaone", "exaone-moe", "exaone4", "falcon", "falcon-h1", "flint", "gemma",
    "gemma-embedding", "gemma-embedding2", "gemma2", "gemma3", "gemma3n", "gemma4", "gemma4-assistant",
    "glm-dsa", "glm4", "glm4moe", "glm5-next", "gpt-oss", "gpt2", "gptj", "gptneox", "granite", "granite_swa",
    "granitehybrid", "granitemoe", "graniteswitch", "grok", "grovemoe", "hrm_text", "hunyuan-dense",
    "hunyuan-moe", "hunyuan_vl", "hy_v3", "hy_v4", "hy_v4_flash", "inkling2", "inkling2_loop", "internlm2",
    "jais", "jais2", "jamba", "jina-bert-v2", "jina-bert-v3", "k2-horizon", "kimi-k3", "kimi-k31",
    "kimi-linear", "kokoro", "kolibri1", "laguna", "lfm2", "lfm2moe", "lfm3", "limite", "llada", "llada-moe",
    "llama", "llama-embed", "llama4", "maincoder", "maion-coder", "mamba", "mamba2", "maple", "mellum",
    "metis16", "mimo2", "minicpm", "minicpm3", "minicpm5_moe", "minimax-01", "minimax-m2", "minimax-m3",
    "mistral-large4", "mistral3", "mistral4", "modern-bert", "moshi", "mpt", "muse-glimmer", "muse-spark",
    "nanbeige", "nemochonk", "nemotron", "nemotron_h", "nemotron_h_moe", "neo-bert", "nomic-bert",
    "nomic-bert-moe", "olmo", "olmo2", "olmoe", "openelm", "orion", "paddleocr", "pangu-embedded", "phi2",
    "phi3", "phimoe", "plamo", "plamo2", "plamo3", "plm", "pockettts", "qwen", "qwen2", "qwen2moe", "qwen2vl",
    "qwen3", "qwen35", "qwen35moe", "qwen3moe", "qwen3next", "qwen3tts", "qwen3vl", "qwen3vlmoe", "qwen4exp",
    "raon1", "refact", "ricursive", "rnd1", "rwkv6", "rwkv6qwen2", "rwkv7", "seed_oss", "sensenova_u1",
    "smallthinker", "smollm3", "spark2_5", "stablelm", "starcoder", "starcoder2", "step35", "t5", "t5encoder",
    "talkie", "tiny-voca", "vllm-decision2", "wavtokenizer-dec", "xing4_0", "xverse", "zaya1", "zonos3",
];

/// `tokenizer.ggml.model`, de `llama-vocab.cpp`.
#[rustfmt::skip]
pub const TOKENIZERS: &[&str] = &[
    "bert", "gemma4", "gpt2", "hybriddna", "llama", "no_vocab", "none", "plamo2", "plamo3", "rwkv", "t5",
    "test", "whitespace",
];

/// `tokenizer.ggml.pre`, de `llama-vocab.cpp`. Solo cuenta con el tokenizador `gpt2`.
#[rustfmt::skip]
pub const PRE_TOKENIZERS: &[&str] = &[
    "a.x-4.0", "afmoe", "bailingmoe", "bailingmoe2", "bilge", "bloom", "chameleon", "chatglm-bpe", "codeshell",
    "cohere2moe", "command-r", "dbrx", "deepseek-coder", "deepseek-llm", "deepseek-r1-qwen", "deepseek-v3",
    "default", "domyn-edge", "domyn-small", "exaone", "exaone-moe", "exaone4", "f2llmv2", "falcon", "falcon-h1",
    "falcon3", "flint", "gemma4", "gigachat", "glm4", "glm5", "gpt-2", "gpt-4o", "gpt3-finnish",
    "granite-docling", "granite-embed-multi-311m", "granite-embed-multi-97m", "grok-2", "hunyuan",
    "hunyuan-dense", "hy_v4", "inkling2", "jais", "jais-2", "jina-de", "jina-es", "jina-v1-en", "jina-v2-code",
    "jina-v2-de", "jina-v2-es", "jina-v5-nano", "joyai-llm", "k2-horizon", "kanana2", "kimi-k2", "kormo",
    "laguna", "lfm2", "llada-moe", "llama-bpe", "llama-v3", "llama3", "llama4", "megrez", "mellum", "mellum2",
    "midm-2.0", "minerva-7b", "minicpm5", "minimax-m2", "mmbert", "modern-bert", "mpt", "nemotron-3.5-embed",
    "olmo", "phi-2", "pixtral", "poro-chat", "qwen2", "qwen35", "qwen4", "raon", "refact", "roberta-bpe",
    "sarvam-moe", "seed-coder", "smaug-bpe", "smollm", "solar-open", "soprano", "spark2_5", "stablelm2",
    "starcoder", "superbpe", "talkie", "tekken", "tekken-num3", "tiny_aya", "trillion", "ufakzeka", "viking",
    "whitespace", "youtu", "zonos3",
];

/// `clip.projector_type` de los archivos `mmproj`, de `mtmd-impl.h`.
#[rustfmt::skip]
pub const PROJECTORS: &[&str] = &[
    "adapter", "chatterbox", "chatterbox_spkenc", "cogvlm", "cohere2v", "cohere_asr_v2", "d1omni_a", "d1omni_v",
    "deepseek41v", "deepseek4v", "deepseekocr", "deepseekocr2", "dots3note_a", "dots3note_v", "dots_ocr",
    "drama3_gen", "exaone4_5", "fish_rt_a", "fish_s2_gen", "fish_s2_spkenc", "gemma3", "gemma3na", "gemma3nv",
    "gemma4a", "gemma4ua", "gemma4uv", "gemma4v", "glm4v", "glm5v", "glma", "granite4_vision", "granite_speech",
    "higgs_audio", "hunyuanvl", "hy_v4_flash", "idefics3", "inkling2v", "internvl", "janus_pro", "kimik25",
    "kimik31", "kimivl", "kokoro", "ldp", "ldpv2", "lfm2", "lfm2a", "lfm3a", "lfm3a_gen", "lfm3vl",
    "lightonocr", "ling3vl", "llama4", "magevl", "meralion", "mimo_audio", "mimovl", "minicpm_ocr_1_0",
    "minicpmv4_6", "minicpmv4_7", "minimax_m3", "minimax_music3_gen", "mlp", "moshi", "moshi_gen",
    "muse-glimmer", "muse-glimmer-1.5", "muse-spark-audio", "musicflamingo", "nemotron_omni",
    "nemotron_transcribe", "nemotron_v2_vl", "paddleocr", "parakeet", "phi4", "pixtral", "pockettts_gen",
    "pockettts_spkenc", "qwen2.5o", "qwen2.5vl_merger", "qwen2a", "qwen2vl_merger", "qwen3a", "qwen3tts_gen",
    "qwen3tts_spkenc", "qwen3vl_merger", "resampler", "reverb_gen", "reverb_spkenc", "sensenova_u1", "soprano",
    "step3vl", "tiny_voca", "ultravox", "vibevoice_asr", "voxcpm2_gen", "voxcpm2_spkenc", "voxtral",
    "voxtral_rt", "yasa2", "youtuvl", "yue2_gen", "zonos3_gen", "zonos3_spkenc",
];

/// Modelos que llama.cpp carga pero que no sirven para conversar: vectores,
/// voz, decisiones, proyectores de imagen y borradores que aceleran a otro modelo.
const NOT_CHAT: &[&str] = &[
    "bert",
    "clef",
    "clef-omni",
    "clef2",
    "clip",
    "cohere_asr_v2",
    "deepseek2-ocr",
    "dflash",
    "eagle3",
    "eurobert",
    "gemma-embedding",
    "gemma-embedding2",
    "gemma4-assistant",
    "jina-bert-v2",
    "jina-bert-v3",
    "kokoro",
    "llama-embed",
    "modern-bert",
    "moshi",
    "neo-bert",
    "nomic-bert",
    "nomic-bert-moe",
    "paddleocr",
    "pockettts",
    "qwen3tts",
    "t5",
    "t5encoder",
    "wavtokenizer-dec",
    "zonos3",
];

/// Arquitecturas con una tabla `per_layer_token_embd` que llama.cpp puede leer
/// del disco sin cargarla (`TENSOR_READ_LAZY`).
pub const DISK_TABLES: &[&str] = &["deepseek41", "gemma4", "hy_v4_flash", "qwen4exp"];

pub fn can_chat(architecture: &str) -> bool {
    ARCHITECTURES.contains(&architecture) && !NOT_CHAT.contains(&architecture)
}

/// llama.cpp se niega a cargar un tokenizador que no conoce. Sin
/// pretokenizador solo avisa.
pub fn knows_tokenizer(model: &str, pre: Option<&str>) -> bool {
    let splits_words = matches!(model, "gpt2" | "hybriddna" | "whitespace");
    TOKENIZERS.contains(&model) && (!splits_words || pre.is_none_or(|pre| pre.is_empty() || PRE_TOKENIZERS.contains(&pre)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex::Regex;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    /// Carpeta del código de llama.cpp que se compila con Nova.
    fn llama_sources() -> PathBuf {
        let output = std::process::Command::new(env!("CARGO"))
            .args(["metadata", "--format-version", "1", "--offline", "--filter-platform"])
            .arg(env!("TAURI_ENV_TARGET_TRIPLE"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let package = metadata["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|package| package["name"] == "llama-cpp-sys-2")
            .expect("Nova ya no usa llama-cpp-sys-2");
        PathBuf::from(package["manifest_path"].as_str().unwrap()).parent().unwrap().join("llama.cpp")
    }

    fn assert_same(name: &str, ours: &[&str], source: &str, pattern: &str) {
        let theirs: BTreeSet<&str> = Regex::new(pattern)
            .unwrap()
            .captures_iter(source)
            .map(|found| found.get(1).unwrap().as_str())
            .filter(|found| *found != "(unknown)")
            .collect();
        assert!(theirs.len() > 5, "{name}: ha cambiado el código de llama.cpp y no se reconoce la lista");
        let ours: BTreeSet<&str> = ours.iter().copied().collect();
        assert_eq!(ours, theirs, "copia en {name} la lista de la derecha: {theirs:?}");
    }

    #[test]
    fn lists_match_the_bundled_llama_cpp() {
        let llama = llama_sources();
        let folder = llama.join("src");
        let read = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap();
        let architectures = read("llama-arch.cpp");
        let start = architectures.find("LLM_ARCH_NAMES = {").unwrap();
        let end = start + architectures[start..].find("};").unwrap();
        assert_same("ARCHITECTURES", ARCHITECTURES, &architectures[start..end], r#"\{\s*LLM_ARCH_\w+,\s*"([^"]+)""#);
        let vocabulary = read("llama-vocab.cpp");
        assert_same("TOKENIZERS", TOKENIZERS, &vocabulary, r#"tokenizer_model == "([^"]+)""#);
        assert_same("PRE_TOKENIZERS", PRE_TOKENIZERS, &vocabulary, r#"tokenizer_pre == "([^"]+)""#);
        let projectors = std::fs::read_to_string(llama.join("tools/mtmd/mtmd-impl.h")).unwrap();
        assert_same("PROJECTORS", PROJECTORS, &projectors, r#"\{\s*PROJECTOR_TYPE_\w+,\s*"([^"]+)""#);
        // Los tensores de lectura diferida los marca cada modelo.
        let lazy = std::fs::read_dir(folder.join("models"))
            .unwrap()
            .filter(|file| {
                let source = std::fs::read_to_string(file.as_ref().unwrap().path()).unwrap();
                source.lines().any(|line| line.contains("TENSOR_READ_LAZY"))
            })
            .count();
        assert_eq!(lazy, DISK_TABLES.len(), "revisa DISK_TABLES");
        assert!(DISK_TABLES.iter().all(|name| ARCHITECTURES.contains(name)));
        assert!(NOT_CHAT.iter().all(|name| ARCHITECTURES.contains(name)));
    }

    #[test]
    fn unknown_tokenizers_are_rejected() {
        assert!(can_chat("qwen35moe") && !can_chat("bert") && !can_chat("flux"));
        assert!(knows_tokenizer("gpt2", Some("qwen2")) && knows_tokenizer("gpt2", None));
        assert!(!knows_tokenizer("gpt2", Some("inventado")) && !knows_tokenizer("inventado", None));
        assert!(knows_tokenizer("llama", Some("inventado")));
    }
}
