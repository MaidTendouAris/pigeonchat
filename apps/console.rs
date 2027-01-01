//! Terminal output shared by the server and its local maintenance tool.
//! Keep the wire protocol, stored data and actual filesystem paths unchanged.
use anyhow::Result;
use clap::Parser;
use std::{fmt::Display, io, path::Path, process::ExitCode};

/// Escape dynamic values (paths, unknown arguments, external diagnostics) only for display.
pub fn ascii(value: impl Display) -> String {
    let mut output = String::new();
    for ch in value.to_string().chars() {
        if ch.is_ascii_graphic() || matches!(ch, ' ' | '\n') {
            output.push(ch);
        } else {
            output.extend(ch.escape_default());
        }
    }
    output
}

pub fn parse<T: Parser>() -> T {
    T::try_parse().unwrap_or_else(|error| {
        // Clap quotes invalid arguments verbatim. Keep its normal help and exit codes.
        if error.to_string().is_ascii() {
            error.exit();
        }
        if error.use_stderr() {
            eprint!("{}", ascii(&error));
        } else {
            print!("{}", ascii(&error));
        }
        std::process::exit(error.exit_code())
    })
}

pub fn diagnostic(error: &anyhow::Error) -> String {
    error
        .chain()
        .map(|cause| {
            // OS error messages follow the host locale, even on an English console.
            if let Some(io) = cause.downcast_ref::<io::Error>()
                && let Some(code) = io.raw_os_error()
            {
                format!("{} (OS error {code})", io.kind())
            } else {
                ascii(cause)
            }
        })
        .collect::<Vec<_>>()
        .join(": ")
}

pub fn finish(result: Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {}", diagnostic(&error));
            ExitCode::FAILURE
        }
    }
}

/// The protocol's file checks also serve localized clients. Keep their validation
/// and replace the client-facing context at the host boundary.
pub fn regular(path: &Path) -> Result<u64> {
    pigeon_protocol::files::regular(path).map_err(|error| {
        if let Ok(source) = error.downcast::<io::Error>() {
            anyhow::Error::new(source).context(format!("Cannot read {}", path.display()))
        } else {
            anyhow::anyhow!(
                "Expected a regular file. Links and directories are unsupported: {}",
                path.display()
            )
        }
    })
}
