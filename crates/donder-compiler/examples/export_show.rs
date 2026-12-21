//! Produce a device image and expected packed frame checksums without
//! connecting to a controller. See firmware/esp32/README.md.
use donder_compiler::{Compiler, Target};
use donder_ir::Op;
use donder_model::{
    Selection,
    data::{Declaration, Protocol, Target as Object},
};
use donder_runtime::Player;
use donder_values::Tick;
use std::{env, fmt::Write, path::Path};

fn main() -> Result<(), String> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let [root, name, controller, output] = args.as_slice() else {
        return Err("Expected PROJECT SEQUENCE CONTROLLER OUTPUT.dondershow".into());
    };
    let file = Path::new(output);
    if file.extension().is_none_or(|s| s != "dondershow") {
        return Err("Give the image a .dondershow extension".into());
    }
    let mut session = donder_project_io::load(Path::new(root)).map_err(|e| format!("{e:?}"))?;
    let show = session
        .find(Object::Sequence, name)
        .ok_or_else(|| format!("Unknown sequence {name}"))?;
    let id = session
        .find(Object::Controller, controller)
        .ok_or_else(|| format!("Unknown controller {controller}"))?;
    let selection = match session.project.get(id).map_err(|e| e.message)? {
        Declaration::Controller(c) => match &c.protocol {
            Protocol::Donder { ports, .. } => {
                Selection::physical(id, ports).map_err(|e| e.message)?
            }
            _ => return Err("Choose a Donder controller".into()),
        },
        _ => return Err("Expected a controller".into()),
    };
    let built = session
        .program(show, &selection, &mut Default::default())
        .map_err(|e| format!("{e:?}"))?;
    let program = &built.program;
    let Op::Show(spec) = &program.definitions().term(program.root()).unwrap().op else {
        unreachable!()
    };
    let image = Compiler::default()
        .compile(program, &Target::ESP32)
        .map_err(|e| e.to_string())?;
    let layout = image.layout();
    layout.check_classic().map_err(|e| format!("{e:?}"))?;
    let mut storage = vec![0; layout.workspace_words()];
    let mut player =
        Player::in_place(image.borrowed(), &mut storage).map_err(|e| format!("{e:?}"))?;
    let mut checksums = String::new();
    let mut frame = Vec::new();
    for i in 0..32 {
        let tick = Tick((u64::from(spec.duration.0) * i / 32) as u32);
        frame.clear();
        frame.extend(player.render(tick).ports().flatten());
        writeln!(checksums, "{} {}", tick.0, crc32fast::hash(&frame)).unwrap();
    }
    if let Some(dir) = file.parent() {
        fs_err::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs_err::write(file, image.bytes()).map_err(|e| e.to_string())?;
    fs_err::write(file.with_extension("checksums"), checksums).map_err(|e| e.to_string())?;
    println!(
        "{} image bytes + {} workspace bytes = {} bytes, id {:08x}",
        layout.image_bytes(),
        layout.workspace_bytes(),
        layout.required(),
        image.identity()
    );
    Ok(())
}
