use super::*;

/// GGUF Llama mínimo: una capa, pesos cero salvo lo que hace que «a» siga a todo.
fn tiny() -> Vec<u8> {
    let string = |out: &mut Vec<u8>, s: &str| {
        out.extend((s.len() as u64).to_le_bytes());
        out.extend(s.as_bytes());
    };
    let words = ["<unk>", "<s>", "\u{2581}", "a", "b", "\u{2581}a", "<0x0A>"];
    let tensors: Vec<(String, [usize; 2], Vec<f32>)> = {
        let t = |name: &str, columns: usize, rows: usize, fill: f32| {
            (
                name.to_string(),
                [columns, rows],
                vec![fill; columns * rows],
            )
        };
        let mut embedding = t("token_embd.weight", 2, 7, 0.0);
        embedding.2.fill(1.0);
        let mut output = t("output.weight", 2, 7, 0.0);
        output.2[3 * 2..4 * 2].fill(1.0);
        let mut all = vec![embedding, output, t("output_norm.weight", 2, 1, 1.0)];
        for (part, columns, rows) in [
            ("attn_norm", 2, 1),
            ("attn_q", 2, 2),
            ("attn_k", 2, 2),
            ("attn_v", 2, 2),
            ("attn_output", 2, 2),
            ("ffn_norm", 2, 1),
            ("ffn_gate", 2, 4),
            ("ffn_up", 2, 4),
            ("ffn_down", 4, 2),
        ] {
            all.push(t(&format!("blk.0.{part}.weight"), columns, rows, 0.0));
        }
        all
    };
    let mut out = b"GGUF".to_vec();
    out.extend(3_u32.to_le_bytes());
    out.extend((tensors.len() as u64).to_le_bytes());
    let numbers = [
        ("llama.embedding_length", 2),
        ("llama.feed_forward_length", 4),
        ("llama.block_count", 1),
        ("llama.attention.head_count", 1),
        ("llama.attention.head_count_kv", 1),
        ("llama.context_length", 8),
        ("llama.rope.dimension_count", 2),
    ];
    out.extend((numbers.len() as u64 + 4).to_le_bytes());
    string(&mut out, "general.architecture");
    out.extend(8_u32.to_le_bytes());
    string(&mut out, "llama");
    for (key, value) in numbers {
        string(&mut out, key);
        out.extend(4_u32.to_le_bytes());
        out.extend(u32::to_le_bytes(value));
    }
    string(&mut out, "llama.attention.layer_norm_rms_epsilon");
    out.extend(6_u32.to_le_bytes());
    out.extend(1e-5_f32.to_le_bytes());
    for (key, element) in [("tokens", 8_u32), ("scores", 6)] {
        string(&mut out, &format!("tokenizer.ggml.{key}"));
        out.extend(9_u32.to_le_bytes());
        out.extend(element.to_le_bytes());
        out.extend((words.len() as u64).to_le_bytes());
        for (i, word) in words.iter().enumerate() {
            if element == 8 {
                string(&mut out, word);
            } else {
                out.extend((i as f32).to_le_bytes());
            }
        }
    }
    let mut offset = 0_u64;
    for (name, [columns, rows], data) in &tensors {
        string(&mut out, name);
        out.extend(2_u32.to_le_bytes());
        out.extend((*columns as u64).to_le_bytes());
        out.extend((*rows as u64).to_le_bytes());
        out.extend(0_u32.to_le_bytes());
        out.extend(offset.to_le_bytes());
        offset += (data.len() as u64 * 4).next_multiple_of(32);
    }
    out.resize(out.len().next_multiple_of(32), 0);
    for (_, _, data) in &tensors {
        out.extend(data.iter().flat_map(|v| v.to_le_bytes()));
        out.resize(out.len().next_multiple_of(32), 0);
    }
    out
}

fn text(model: &Model, id: u32) -> Vec<u8> {
    let mut out = Vec::new();
    model.decode(id, &mut |b| out.push(b));
    out
}

#[test]
fn tokenizes_generates_and_decodes() {
    let file = tiny();
    let model = Model::parse(&file).unwrap_or_else(|e| panic!("{e:?}"));
    let mut ids = [0; 8];
    let count = model.encode("a b", &mut ids).unwrap();
    assert_eq!(ids[..count], [1, 5, 2, 4]);
    assert_eq!(model.encode("z", &mut ids), None, "letra desconocida");

    let mut scratch = vec![0.0; model.scratch_len(8)];
    for position in 0..8 {
        assert_eq!(model.step(1, position, 8, &mut scratch), Ok(3));
    }
    assert_eq!(model.step(1, 8, 8, &mut scratch), Err(Error::Scratch));
    assert_eq!(model.step(99, 0, 8, &mut scratch), Err(Error::Scratch));
    assert_eq!(model.step(1, 0, 8, &mut []), Err(Error::Scratch));
    assert_eq!(text(&model, 5), b" a");
    assert_eq!(text(&model, 6), b"\n");
}

#[test]
fn damaged_files_are_rejected_without_panicking() {
    let file = tiny();
    for length in 0..file.len() {
        assert!(Model::parse(&file[..length]).is_err(), "{length}");
    }
    for at in 0..file.len() {
        let mut bad = file.clone();
        bad[at] ^= 0xFF;
        if let Ok(model) = Model::parse(&bad) {
            let mut scratch = vec![0.0; 4096];
            let _ = model.step(1, 0, 4, &mut scratch);
        }
    }
}

/// Solo si el modelo está descargado.
#[test]
fn continues_a_story_with_the_real_model() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../models/stories260K.gguf");
    let Ok(file) = std::fs::read(path) else {
        eprintln!("sin {path}: prueba omitida");
        return;
    };
    let model = Model::parse(&file).unwrap_or_else(|e| panic!("{e:?}"));
    let mut ids = [0; 64];
    let prompt = model.encode("Once upon a time", &mut ids).unwrap();
    let mut scratch = vec![0.0; model.scratch_len(128)];
    let mut story = Vec::new();
    let mut token = ids[0];
    for position in 0..80 {
        let next = model.step(token, position, 128, &mut scratch).unwrap();
        token = if position + 1 < prompt {
            ids[position + 1]
        } else {
            model.decode(next, &mut |b| story.push(b));
            next
        };
    }
    println!(
        "context={} scratch={} prompt={:?}\n{}",
        model.context,
        scratch.len() * 4,
        &ids[..prompt],
        String::from_utf8_lossy(&story)
    );
    assert!(story.len() > 100);
}
