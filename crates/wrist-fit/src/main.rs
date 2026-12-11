//! `wrist-fit DUMP ID SOFTWARE-VERSION OUT-DIR`: writes activity ID from a `workout dump`
//! capture into OUT-DIR as the watch running SOFTWARE-VERSION (in hundredths) would, and prints
//! the file's path.

use std::process::ExitCode;

fn run(args: &[String]) -> Result<String, String> {
    let [dump, id, version, out] = args else {
        return Err("usage: wrist-fit DUMP ID SOFTWARE-VERSION OUT-DIR".into());
    };
    let text = std::fs::read_to_string(dump).map_err(|e| format!("{dump}: {e}"))?;
    let id = id.parse().map_err(|_| format!("not an activity number: {id}"))?;
    let version = version.parse().map_err(|_| format!("not a version in hundredths: {version}"))?;
    let mut log = wrist_fit::parse(&text)?;
    let (bytes, summary) = wrist_fit::render(&mut log, id, version)?;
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
