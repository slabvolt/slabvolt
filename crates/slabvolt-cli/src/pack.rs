//! `slabvolt pack` and `slabvolt unpack` command-line subcommands.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use slabvolt_circuit::pack::{
    PackLimits, PackOptions, UnpackMode, UnpackOptions, inspect_pack, pack_project, unpack_project,
};
use slabvolt_circuit::project::PACK_EXTENSION;
use slabvolt_circuit::share::ShareLink;

const DEFAULT_WEB_APP_BASE: &str = "https://slabvolt.com/";

const PACK_USAGE: &str = "\
Usage:
  slabvolt pack <PROJECT_DIR|FILE.circuit.toml> [--out FILE.slabvolt] [--parts DIR] [--name TITLE] [--share-url HTTPS_URL]
";

const UNPACK_USAGE: &str = "\
Usage:
  slabvolt unpack <ARCHIVE.slabvolt|ARCHIVE.zip|DIR|file://...> <DEST_DIR> [--force]
  slabvolt unpack --list <ARCHIVE.slabvolt|ARCHIVE.zip|DIR|file://...>
";

pub(crate) fn run_pack(args: &[String]) -> ExitCode {
    if matches!(args.first().map(String::as_str), Some("-h" | "--help")) {
        println!("{PACK_USAGE}");
        return ExitCode::SUCCESS;
    }
    match pack_cmd(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn run_unpack(args: &[String]) -> ExitCode {
    if matches!(args.first().map(String::as_str), Some("-h" | "--help")) {
        println!("{UNPACK_USAGE}");
        return ExitCode::SUCCESS;
    }
    match unpack_cmd(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn pack_cmd(args: &[String]) -> Result<(), String> {
    let mut source: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut parts_dir: Option<PathBuf> = None;
    let mut name: Option<String> = None;
    let mut share_url: Option<String> = None;

    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--out" | "-o" => out = Some(it.next().ok_or("--out needs an archive path")?.into()),
            "--parts" => parts_dir = Some(it.next().ok_or("--parts needs a directory")?.into()),
            "--name" => name = Some(it.next().ok_or("--name needs a project title")?.clone()),
            "--share-url" => {
                share_url = Some(it.next().ok_or("--share-url needs an https:// URL")?.clone());
            }
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s if source.is_none() => source = Some(PathBuf::from(s)),
            s => return Err(format!("unexpected argument '{s}'")),
        }
    }

    let source = source.ok_or_else(|| format!("pack needs a project folder or *.circuit.toml file\n{PACK_USAGE}"))?;
    let dest = out.unwrap_or_else(|| default_archive_path(&source));

    // Validate --share-url before writing anything so bad URLs fail fast.
    let formatted_share = match &share_url {
        Some(url) => {
            let link = ShareLink::parse(url).map_err(|e| e.to_string())?;
            let web = link.format_web_url(DEFAULT_WEB_APP_BASE).map_err(|e| e.to_string())?;
            Some(web)
        }
        None => None,
    };

    let opts = PackOptions {
        name,
        parts_dir,
        limits: PackLimits::default(),
    };
    let summary = pack_project(&source, &dest, &opts).map_err(|e| e.to_string())?;

    println!(
        "packed {} ({} files, {} -> {} bytes)",
        summary.archive.display(),
        summary.entry_count,
        summary.uncompressed_bytes,
        summary.compressed_bytes
    );
    if !summary.excluded_secrets.is_empty() {
        eprintln!(
            "note: skipped {} secret/credential file(s): {}",
            summary.excluded_secrets.len(),
            summary.excluded_secrets.join(", ")
        );
    }
    if let Some(web_url) = formatted_share {
        println!("share link: {web_url}");
    }
    Ok(())
}

fn unpack_cmd(args: &[String]) -> Result<(), String> {
    let mut list_only = false;
    let mut mode = UnpackMode::CleanOnly;
    let mut positional: Vec<String> = Vec::new();

    for arg in args {
        match arg.as_str() {
            "--list" | "-l" => list_only = true,
            "--force" | "-f" => mode = UnpackMode::Overwrite,
            s if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            s => positional.push(s.to_owned()),
        }
    }

    let raw_source = positional
        .first()
        .ok_or_else(|| format!("unpack needs a pack archive or folder\n{UNPACK_USAGE}"))?;
    let link = ShareLink::parse(raw_source).map_err(|e| e.to_string())?;
    if link.requires_network() {
        return Err(format!(
            "refusing to download '{raw_source}' over the network automatically; \
             download the archive first after verifying the source, or open the share link in the desktop/web app with network consent"
        ));
    }
    let source_path = PathBuf::from(
        link.local_path()
            .ok_or_else(|| "share link did not resolve to a local path".to_owned())?,
    );

    if list_only {
        if positional.len() > 1 {
            return Err("unpack --list takes only one archive path".to_owned());
        }
        let info = inspect_pack(&source_path, &PackLimits::default()).map_err(|e| e.to_string())?;
        println!("project: {} (format = {})", info.manifest.name, info.manifest.format);
        println!("circuit: {}", info.manifest.circuit);
        for entry in &info.entries {
            println!("  {:>8}  {}", entry.uncompressed_bytes, entry.path);
        }
        println!(
            "{} file(s), {} uncompressed bytes",
            info.entries.len(),
            info.total_uncompressed_bytes
        );
        return Ok(());
    }

    let dest = positional
        .get(1)
        .map(PathBuf::from)
        .ok_or_else(|| format!("unpack needs a destination directory\n{UNPACK_USAGE}"))?;
    if positional.len() > 2 {
        return Err(format!("unexpected argument '{}'", positional[2]));
    }

    let opts = UnpackOptions {
        mode,
        limits: PackLimits::default(),
    };
    let summary = unpack_project(&source_path, &dest, &opts).map_err(|e| e.to_string())?;
    println!(
        "unpacked {} ({} files, {} bytes) -> {}",
        summary.manifest.name,
        summary.files_written,
        summary.total_bytes,
        summary.dest.display()
    );
    println!("circuit: {}", summary.circuit_path.display());
    Ok(())
}

fn default_archive_path(source: &Path) -> PathBuf {
    let stem = source
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.strip_suffix(slabvolt_circuit::fs::SUFFIX).unwrap_or(s))
        .filter(|s| !s.is_empty())
        .unwrap_or("project");
    PathBuf::from(format!("{stem}.{PACK_EXTENSION}"))
}
