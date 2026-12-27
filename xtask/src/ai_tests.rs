//! El cuento que genera Nano OS debe ser el mismo que genera el host.

use crate::install_tests::{blank_disk, disk_args};
use crate::{Media, QEMU_SUCCESS, TIMEOUT, bundle, expect, installer, model, qemu};

const PROMPT: &str = "Once upon a time";
const CONTEXT: usize = 80;

/// Las líneas que debe registrar el programa, calculadas en el host.
fn reference(file: &[u8]) -> Result<Vec<String>, String> {
    let model = nano_ai::Model::parse(file).map_err(|e| format!("modelo: {e:?}"))?;
    let mut ids = [0; 32];
    let prompt = model.encode(PROMPT, &mut ids).ok_or("principio")?;
    let mut scratch = vec![0.0; model.scratch_len(CONTEXT)];
    let mut text = PROMPT.as_bytes().to_vec();
    let mut token = ids[0];
    for position in 0..CONTEXT {
        let next = model
            .step(token, position, CONTEXT, &mut scratch)
            .map_err(|e| format!("modelo: {e:?}"))?;
        token = if position + 1 < prompt {
            ids[position + 1]
        } else {
            model.decode(next, &mut |b| text.push(b));
            next
        };
    }
    Ok(text
        .split(|&b| b == b'\n')
        .flat_map(|line| line.chunks(80))
        .map(|line| String::from_utf8_lossy(line).into_owned())
        .collect())
}

fn told(serial: &str) -> Vec<&str> {
    serial
        .lines()
        .filter(|l| l.contains("NANO process.log "))
        .filter_map(|l| l.split_once("name=storyteller "))
        .map(|(_, text)| text.trim_end_matches('\r'))
        .filter(|t| !t.starts_with("context="))
        .collect()
}

pub fn run() -> Result<(), String> {
    let Ok(file) = model() else {
        println!("omitido ai:: (sin {})", crate::MODEL_PATH);
        return Ok(());
    };
    let wanted = reference(&file)?;

    let args = disk_args(&blank_disk("disk-ai.img")?, "");
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();

    let iso = installer("ai")?;
    let run = qemu::headless(Some(&iso), &extra, TIMEOUT)?;
    expect(&run, QEMU_SUCCESS, &["NANO install=ok", "NANO READY"])?;
    println!("ok ai::installs-with-its-model");

    let run = qemu::headless(None, &extra, TIMEOUT)?;
    let markers = [
        "NANO model bytes=",
        "name=storyteller context=80",
        "name=storyteller code=0",
        "NANO model.elapsed_ms=",
        "NANO processes.leaked_bytes=0",
        "NANO READY",
    ];
    expect(&run, QEMU_SUCCESS, &markers)?;
    // El logger es otro proceso: su línea no tiene un orden fijo frente a estas.
    if !run.serial.contains("name=logger story finished") {
        return Err(format!(
            "ai: el logger no recibió el aviso:\n{}",
            run.serial
        ));
    }
    if told(&run.serial) != wanted {
        return Err(format!("ai: se esperaba {wanted:#?}:\n{}", run.serial));
    }
    for line in run.serial.lines().filter(|l| l.contains("NANO model")) {
        println!("{}", line.trim_end());
    }
    println!("ok ai::same-story-as-the-host");

    // Sin el modelo, el programa lo dice y el arranque sigue.
    let media = Media {
        live: None,
        initrd: None,
        packages: Some(bundle(&["logger", "storyteller"])?),
        install: None,
        remove: None,
        setup: None,
        model: None,
    };
    let iso = crate::build_media("nano-ai-empty", None, media)?.iso;
    let run = qemu::headless(Some(&iso), &[], TIMEOUT)?;
    let markers = ["name=storyteller no model", "code=1", "NANO READY"];
    expect(&run, QEMU_SUCCESS, &markers)?;
    println!("ok ai::without-model");
    Ok(())
}
