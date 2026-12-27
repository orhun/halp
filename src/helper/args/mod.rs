/// Helper module for Help and Version checks variants.
pub mod common;

use crate::config::Config;
use crate::error::{Error, Result};
use crate::helper::tty::TtyCommand;
use colored::*;
use process_control::{ChildExt, Control};
use std::io::Write;
use std::process::Stdio;
use std::time::Duration;

/// Emoticon for "checking" message.
const CHECK_EMOTICON: &str = "(°ロ°)";
/// Emoticon for "found" message.
pub const FOUND_EMOTICON: &str = "\\(^ヮ^)/";
/// Emoticon for "fail" message.
pub const FAIL_EMOTICON: &str = "(×﹏×)";
/// Emoticon for debug messages.
const DEBUG_EMOTICON: &str = "(o_O)";
/// Separator for output.
const OUTPUT_SEPARATOR: &str = "---";

/// Returns true if every probe reported the shell's command-not-found status.
fn check_args<'a, ArgsIter: Iterator<Item = &'a str>, Output: Write>(
    cmd: &str,
    args: ArgsIter,
    verbose: bool,
    timeout: u64,
    output: &mut Output,
) -> Result<bool> {
    let mut missing = true;
    for arg in args {
        let command = format!("{} {}", cmd, arg);
        writeln!(
            output,
            "{}  {} '{}'",
            CHECK_EMOTICON.magenta(),
            "checking".green().bold(),
            command.white().italic()
        )?;
        let cmd_out = TtyCommand::new(&command)?
            .env("PAGER", "")
            .stderr(Stdio::inherit())
            .stdout(Stdio::piped())
            .spawn()?
            .controlled_with_output()
            .time_limit(Duration::from_secs(timeout))
            .terminate_for_timeout()
            .wait()?
            .ok_or_else(|| Error::TimeoutError(timeout))?;
        missing &= cmd_out.status.code() == Some(127);
        if cmd_out.status.success() {
            writeln!(
                output,
                "{} {} '{}' argument found!",
                FOUND_EMOTICON.magenta(),
                "success".cyan().bold(),
                arg.white().italic()
            )?;
            writeln!(output, "{}", OUTPUT_SEPARATOR.bright_black())?;
            output.write_all(&cmd_out.stdout)?;
            writeln!(output, "{}", OUTPUT_SEPARATOR.bright_black())?;
            break;
        } else {
            writeln!(
                output,
                "{}      {} '{}' argument not found.",
                FAIL_EMOTICON.magenta(),
                "fail".red().bold(),
                arg.white().italic()
            )?;
            if verbose {
                writeln!(
                    output,
                    "{}      {}",
                    DEBUG_EMOTICON.magenta(),
                    "debug".yellow().bold(),
                )?;
                if !cmd_out.stdout.is_empty() {
                    writeln!(output, "{}:", "stdout".white().italic())?;
                    writeln!(output, "{}", OUTPUT_SEPARATOR.bright_black())?;
                    output.write_all(&cmd_out.stdout)?;
                    writeln!(output, "{}", OUTPUT_SEPARATOR.bright_black())?;
                }
                if !cmd_out.stderr.is_empty() {
                    writeln!(output, "{}:", "stderr".white().italic())?;
                    writeln!(output, "{}", OUTPUT_SEPARATOR.bright_black())?;
                    output.write_all(&cmd_out.stderr)?;
                    writeln!(output, "{}", OUTPUT_SEPARATOR.bright_black())?;
                }
            }
        }
    }
    Ok(missing)
}

/// Rank nearby executable names without running any of them.
#[cfg(unix)]
fn suggestions(cmd: &str, path: &std::ffi::OsStr, cwd: &std::path::Path) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;

    let is_executable = |file: std::path::PathBuf| {
        file.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    let is_name = |s: &str| {
        !s.is_empty()
            && !s.starts_with('-')
            && s.chars().all(|c| c.is_alphanumeric() || "-_+.".contains(c))
    };
    if !is_name(cmd) {
        return Vec::new();
    }

    // Empty PATH entries refer to the current directory. A directory may
    // allow searching by name even when its contents cannot be listed.
    let dirs: Vec<_> = std::env::split_paths(path)
        .map(|dir| cwd.join(dir))
        .collect();
    if dirs.iter().any(|dir| is_executable(dir.join(cmd))) {
        return Vec::new();
    }

    let len = cmd.chars().count();
    let limit = if len < 3 { 1 } else { 2 };
    let mut matches = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !is_name(&name) || len.abs_diff(name.chars().count()) > limit {
                continue;
            }
            let distance = strsim::osa_distance(cmd, &name);
            if distance != 0 && distance <= limit && is_executable(entry.path()) {
                matches.push((distance, name));
            }
        }
    }
    matches.sort_unstable();
    matches.dedup();
    matches.into_iter().take(3).map(|(_, name)| name).collect()
}

/// Shows command-line help about the given command.
pub fn get_args_help<Output: Write>(
    cmd: &str,
    config: &Config,
    verbose: bool,
    output: &mut Output,
) -> Result<()> {
    if cmd.trim().is_empty() {
        return Ok(());
    }
    if let Some(ref args) = config.check_args {
        if args.is_empty() {
            return Ok(());
        }
        let mut checked = false;
        let mut missing = true;
        for arg_variants in [
            (config.check_version).then(|| &args[0]),
            (config.check_help && args.len() >= 2).then(|| &args[1]),
        ]
        .iter()
        .flatten()
        {
            checked |= !arg_variants.is_empty();
            missing &= check_args(
                cmd,
                arg_variants.iter().map(|v| v.as_str()),
                verbose,
                config
                    .timeout
                    .unwrap_or_else(|| Config::default().timeout.unwrap_or_default()),
                output,
            )?;
        }
        if checked && missing {
            #[cfg(unix)]
            if let Some(path) = std::env::var_os("PATH") {
                let names = suggestions(cmd, &path, std::path::Path::new("."));
                if !names.is_empty() {
                    writeln!(
                        output,
                        "'{cmd}' not found. Did you mean {}?",
                        names.join(", ")
                    )?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helper::args::common::{HelpArg, VersionArg};
    use pretty_assertions::assert_eq;
    use std::path::PathBuf;

    #[cfg(unix)]
    #[test]
    fn test_command_suggestions() -> Result<()> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        use std::{env, fs};

        let dir = env::temp_dir().join(format!("halp-suggestions-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let git = dir.join("git");
        fs::write(&git, "")?;
        fs::set_permissions(&git, fs::Permissions::from_mode(0o755))?;
        for name in ["gti3", "gti2", "gti4", "gti\n", "gtime"] {
            symlink(&git, dir.join(name))?;
        }
        fs::create_dir(dir.join("gt"))?;
        fs::write(dir.join("gi"), "")?;

        let path = env::join_paths([&dir, &dir]).expect("valid test path");
        let names = suggestions("gti", &path, &dir);
        let exact = suggestions("git", &path, &dir);
        let explicit = suggestions("./gti", &path, &dir);
        let distant = suggestions("unrelated", &path, &dir);

        let cwd = dir.join("work");
        fs::create_dir(&cwd)?;
        symlink(&git, cwd.join("gti"))?;
        let path = env::join_paths([&dir, &PathBuf::new()]).expect("valid test path");
        let local = suggestions("gti", &path, &cwd);
        let from_cwd = suggestions("git", std::ffi::OsStr::new(""), &cwd);
        fs::set_permissions(&cwd, fs::Permissions::from_mode(0o111))?;
        let search_only = suggestions("gti", &path, &cwd);
        fs::set_permissions(&cwd, fs::Permissions::from_mode(0o755))?;
        fs::remove_dir_all(dir)?;

        assert_eq!(names, ["git", "gti2", "gti3"]);
        assert!(exact.is_empty());
        assert!(explicit.is_empty());
        assert!(distant.is_empty());
        assert!(local.is_empty());
        assert_eq!(from_cwd, ["gti"]);
        assert!(search_only.is_empty());
        Ok(())
    }

    /// Returns the path of the test binary.
    fn get_test_bin() -> String {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("debug")
            .join(concat!(env!("CARGO_PKG_NAME"), "-test"))
            .to_string_lossy()
            .to_string()
    }

    #[test]
    fn test_check_version_args() -> Result<()> {
        let mut output = Vec::new();
        check_args(
            &get_test_bin(),
            VersionArg::variants().iter().map(|v| v.as_str()),
            false,
            5,
            &mut output,
        )?;
        println!("{}", String::from_utf8_lossy(&output));
        assert_eq!(
            r"(°ロ°)  checking 'test --version'
\(^ヮ^)/ success '--version' argument found!
---
halp 0.1.0
---",
            String::from_utf8_lossy(&output)
                .replace('\r', "")
                .replace(&get_test_bin(), "test")
                .replace(env!("CARGO_PKG_VERSION"), "0.1.0")
                .trim()
        );

        Ok(())
    }

    #[test]
    fn test_check_help_args() -> Result<()> {
        let mut output = Vec::new();
        let missing = check_args(
            &get_test_bin(),
            HelpArg::variants().iter().rev().map(|v| v.as_str()),
            true,
            5,
            &mut output,
        )?;
        assert!(!missing);
        assert_eq!(
            r"(°ロ°)  checking 'test -H'
(×﹏×)      fail '-H' argument not found.
(o_O)      debug
stdout:
---
error: unexpected argument '-H' found

Usage: test

For more information, try '--help'.
---
(°ロ°)  checking 'test help'
(×﹏×)      fail 'help' argument not found.
(o_O)      debug
stdout:
---
error: unexpected argument 'help' found

Usage: test

For more information, try '--help'.
---
(°ロ°)  checking 'test -h'
\(^ヮ^)/ success '-h' argument found!
---
Usage: test

Options:
  -h, --help     Print help
  -V, --version  Print version
---",
            String::from_utf8_lossy(&output)
                .replace('\r', "")
                .replace(&get_test_bin(), "test")
                .trim()
        );

        Ok(())
    }

    #[test]
    fn test_get_default_help() -> Result<()> {
        let config = Config::default();
        let mut output = Vec::new();
        get_args_help(&get_test_bin(), &config, false, &mut output)?;
        println!("{}", String::from_utf8_lossy(&output));
        assert_eq!(
            r"(°ロ°)  checking 'test --version'
\(^ヮ^)/ success '--version' argument found!
---
halp 0.1.0
---
(°ロ°)  checking 'test --help'
\(^ヮ^)/ success '--help' argument found!
---
Usage: test

Options:
  -h, --help     Print help
  -V, --version  Print version
---",
            String::from_utf8_lossy(&output)
                .replace('\r', "")
                .replace(&get_test_bin(), "test")
                .replace(env!("CARGO_PKG_VERSION"), "0.1.0")
                .trim()
        );
        Ok(())
    }

    #[test]
    fn test_get_args_help() -> Result<()> {
        let config = Config {
            check_args: Some(vec![vec![String::from("-x")], vec![String::from("-V")]]),
            ..Default::default()
        };
        let mut output = Vec::new();
        get_args_help(&get_test_bin(), &config, false, &mut output)?;
        println!("{}", String::from_utf8_lossy(&output));
        assert_eq!(
            r"(°ロ°)  checking 'test -x'
(×﹏×)      fail '-x' argument not found.
(°ロ°)  checking 'test -V'
\(^ヮ^)/ success '-V' argument found!
---
halp 0.1.0
---",
            String::from_utf8_lossy(&output)
                .replace('\r', "")
                .replace(&get_test_bin(), "test")
                .replace(env!("CARGO_PKG_VERSION"), "0.1.0")
                .trim()
        );
        Ok(())
    }

    #[test]
    fn test_do_nothing() -> Result<()> {
        let config = Config {
            check_version: false,
            check_help: false,
            ..Default::default()
        };
        let mut output = Vec::new();
        get_args_help("", &config, false, &mut output)?;
        assert!(String::from_utf8_lossy(&output).is_empty());
        Ok(())
    }
}
