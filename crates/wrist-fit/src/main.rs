//! `wrist-fit DUMP ID VERSION OUT-DIR`: writes activity ID from a `workout dump` capture into
//! OUT-DIR as the watch whose `version` says VERSION would, and prints the file's path.

use std::process::ExitCode;

use wrist_workout::Nonce;

fn run(args: &[String]) -> Result<String, String> {
    let [dump, id, version, out] = args else {
        return Err("usage: wrist-fit DUMP ID VERSION OUT-DIR".into());
    };
    let text = std::fs::read_to_string(dump).map_err(|e| format!("{dump}: {e}"))?;
    let nonce = id.parse().ok().and_then(Nonce::new).ok_or_else(|| format!("not an activity number: {id}"))?;
    let version = wrist_fit::software_version(version).ok_or_else(|| format!("not a version FIT's hundredths hold: {version}"))?;
    let mut log = wrist_fit::parse(&text)?;
    let (bytes, summary) = wrist_fit::render(&mut log, nonce, version)?;
    let path = std::path::Path::new(out).join(wrist_fit::file_name(&summary));
    std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path.display().to_string())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(path) => {
            println!("{path}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("wrist-fit: {e}");
            ExitCode::FAILURE
        }
    }
}
