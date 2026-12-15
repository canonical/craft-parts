//! Script generation and craftctl control-server machinery.
//!
//! Mirrors `craft_parts/executor/step_handler.py`'s pure pieces:
//! `_create_and_run_script`'s script text, `_run_craftctl_shim`'s
//! preamble text, and the select()-based control-server pump. The
//! script *execution* itself (process.run) stays behind the backend
//! boundary; text generation here is byte-compatible with Python.

/// The marker emitted by the bash shim when `craftctl default` fails.
pub const CRAFTCTL_DEFAULT_FAILED_MARKER: &str = "__CRAFTCTL_DEFAULT_FAILED__";

/// Generate the shell script text for a step's commands, byte-compatible
/// with Python's `_create_and_run_script` file contents.
///
/// Layout: `#!/bin/bash`, `set -euo pipefail`, optional `source`
/// of the environment script, `set -x`, then one command per line.
pub fn create_script(
    commands: &[String],
    environment_script_path: Option<&std::path::Path>,
) -> String {
    let mut script = String::from("#!/bin/bash\nset -euo pipefail\n");
    if let Some(env_path) = environment_script_path {
        script.push_str(&format!("source {}\n", env_path.display()));
    }
    script.push_str("set -x\n");
    for cmd in commands {
        script.push_str(cmd);
        script.push('\n');
    }
    script
}

/// Generate the environment script contents for a scriptlet: the
/// `PARTS_CTL_SOCKET` export prepended to the step environment.
pub fn scriptlet_environment(step_env: &str, ctl_socket_path: &std::path::Path) -> String {
    format!(
        "export PARTS_CTL_SOCKET={}\n{}",
        ctl_socket_path.display(),
        step_env
    )
}

/// Generate the craftctl bash shim preamble injected for overlay and
/// build-slices scriptlets (chroot contexts without the craftctl
/// client). Byte-compatible with `_run_craftctl_shim`'s preamble.
pub fn craftctl_shim_preamble(
    default_commands: &[String],
    scriptlet_name: &str,
    default_cwd: Option<&std::path::Path>,
) -> String {
    let indented_commands = match default_cwd {
        Some(cwd) => {
            // A subshell keeps the plugin's cd/export/set state out of
            // the scriptlet's shell (mirrors the separate build script).
            let body: Vec<String> =
                std::iter::once(format!("cd {}", shlex_quote(&cwd.to_string_lossy())))
                    .chain(default_commands.iter().cloned())
                    .collect();
            let indented: Vec<String> = body.iter().map(|c| format!("        {c}")).collect();
            format!("    (\n{}\n    )", indented.join("\n"))
        }
        None => {
            if default_commands.is_empty() {
                "    :".to_string()
            } else {
                let indented: Vec<String> = default_commands
                    .iter()
                    .map(|c| format!("    {c}"))
                    .collect();
                indented.join("\n")
            }
        }
    };

    let mut out = String::new();
    out.push_str("__craftctl_default() {\n");
    out.push_str(&indented_commands);
    out.push_str("\n}\nexport -f __craftctl_default\n\ncraftctl() {\n");
    out.push_str("    if [ \"$#\" -eq 1 ] && [ \"$1\" = \"default\" ]; then\n");
    out.push_str("        if ! bash -euo pipefail -c \"__craftctl_default\"; then\n");
    out.push_str(&format!(
        "            (set +x; echo \"{}\" >&2)\n",
        CRAFTCTL_DEFAULT_FAILED_MARKER
    ));
    out.push_str("            return 1\n        fi\n    else\n");
    out.push_str(&format!(
        "        echo \"Error: craftctl ${{1-}} cannot be used in {scriptlet_name}\" >&2\n"
    ));
    out.push_str("        return 1\n    fi\n}\nexport -f craftctl\n");
    out
}

/// Generate the full shimmed script content (`_run_craftctl_shim`'s
/// script_content).
pub fn craftctl_shim_script(
    scriptlet: &str,
    default_commands: &[String],
    scriptlet_name: &str,
    environment: Option<&str>,
    default_cwd: Option<&std::path::Path>,
) -> String {
    let mut script = String::from("#!/bin/bash\nset -euo pipefail\n");
    if let Some(env) = environment {
        script.push_str(env);
        script.push('\n');
    }
    script.push_str("set -x\n");
    script.push_str(&craftctl_shim_preamble(
        default_commands,
        scriptlet_name,
        default_cwd,
    ));
    script.push_str(scriptlet);
    script.push('\n');
    script
}

/// shlex.quote for a single word.
fn shlex_quote(s: &str) -> String {
    // Safe characters per Python shlex: alphanumeric and _-./:=^~
    let safe = s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-./:=^~_".contains(c));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

// ---------------------------------------------------------------------------
// Control-API command processing
// ---------------------------------------------------------------------------

/// A parsed craftctl client request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlApiCommand {
    Default,
    Set { name: String, value: String },
    Get { name: String },
}

/// Parse the JSON wire message the craftctl client sends.
pub fn parse_control_api_call(payload: &str) -> Result<ControlApiCommand, ControlApiError> {
    let value: serde_json::Value =
        serde_json::from_str(payload).map_err(|_| ControlApiError::InvalidJson {
            payload: payload.to_string(),
        })?;
    let obj = value.as_object().ok_or(ControlApiError::InvalidJson {
        payload: payload.to_string(),
    })?;
    let function = obj
        .get("function")
        .and_then(|v| v.as_str())
        .ok_or(ControlApiError::MissingAttribute("function".to_string()))?;
    let args: Vec<String> = obj
        .get("args")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().map(String::from))
                .collect()
        })
        .ok_or(ControlApiError::MissingAttribute("args".to_string()))?;

    match function {
        "default" => {
            if !args.is_empty() {
                return Err(ControlApiError::InvalidArguments("default".to_string()));
            }
            Ok(ControlApiCommand::Default)
        }
        "set" => {
            if args.len() != 1 {
                return Err(ControlApiError::InvalidArguments("set".to_string()));
            }
            let (name, value) = args[0]
                .split_once('=')
                .ok_or(ControlApiError::WantKeyValue)?;
            Ok(ControlApiCommand::Set {
                name: name.to_string(),
                value: value.to_string(),
            })
        }
        "get" => {
            if args.len() != 1 {
                return Err(ControlApiError::TooManyArgs);
            }
            Ok(ControlApiCommand::Get {
                name: args[0].clone(),
            })
        }
        other => Err(ControlApiError::InvalidCommand(other.to_string())),
    }
}

/// The control-API errors, mirroring `errors.InvalidControlAPICall`
/// messages plus the RuntimeError for invalid JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlApiError {
    InvalidJson {
        payload: String,
    },
    MissingAttribute(String),
    InvalidCommand(String),
    InvalidArguments(String),
    /// Python's get-branch wording: "invalid number of arguments".
    TooManyArgs,
    WantKeyValue,
    /// The project-variable operation failed (ValueError/RuntimeError).
    ProjectVarError(String),
}

impl ControlApiError {
    /// The `ERR` line the server writes back. str(error) for
    /// InvalidControlAPICall is brief\nresolution (PartsError.__str__).
    pub fn error_line(&self, scriptlet_name: &str, part_name: &str) -> String {
        let message = self.message(scriptlet_name, part_name);
        // str() joins brief and resolution with a newline.
        format!("ERR {message}\nReview the scriptlet and make sure it's correct.\n")
    }

    /// The InvalidControlAPICall brief (errors.py:643-646).
    fn message(&self, scriptlet_name: &str, part_name: &str) -> String {
        let message = match self {
            ControlApiError::InvalidJson { .. } => "invalid function call".to_string(),
            ControlApiError::MissingAttribute(attr) => format!("missing attribute {attr}"),
            ControlApiError::InvalidCommand(cmd) => format!("invalid command '{cmd}'"),
            ControlApiError::InvalidArguments(cmd) => {
                format!("invalid arguments to command '{cmd}'")
            }
            ControlApiError::TooManyArgs => {
                "invalid number of arguments to command 'get'".to_string()
            }
            ControlApiError::WantKeyValue => {
                "invalid arguments to command 'set' (want key=value)".to_string()
            }
            ControlApiError::ProjectVarError(msg) => msg.clone(),
        };
        format!(
            "'{scriptlet_name}' in part '{part_name}' executed an invalid control API call: {message}."
        )
    }
}

/// The server-side reply to a command, mirroring the OK/ERR protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlApiReply {
    Ok(Option<String>),
    Err(ControlApiError),
}

impl ControlApiReply {
    pub fn encode(&self) -> String {
        match self {
            ControlApiReply::Ok(Some(value)) => format!("OK {value}\n"),
            ControlApiReply::Ok(None) => "OK\n".to_string(),
            // Context defaults for the test-side helper; the server passes
            // explicit part/scriptlet names.
            ControlApiReply::Err(err) => err.error_line("scriptlet", "part"),
        }
    }

    /// Encode with explicit part/scriptlet context for the ERR line.
    pub fn encode_with_context(&self, scriptlet_name: &str, part_name: &str) -> String {
        match self {
            ControlApiReply::Ok(Some(value)) => format!("OK {value}\n"),
            ControlApiReply::Ok(None) => "OK\n".to_string(),
            ControlApiReply::Err(err) => err.error_line(scriptlet_name, part_name),
        }
    }
}

/// Process one control-API command: pure decision logic; the
/// project-variable operations dispatch through the provided closures
/// (the live Python state lives behind them).
pub fn process_api_command(
    payload: &str,
    set_var: &mut dyn FnMut(&str, &str) -> Result<(), String>,
    get_var: &mut dyn FnMut(&str) -> Result<String, String>,
    run_default: &mut dyn FnMut() -> Result<(), ControlApiError>,
) -> ControlApiReply {
    let command = match parse_control_api_call(payload) {
        Ok(cmd) => cmd,
        Err(err) => return ControlApiReply::Err(err),
    };
    match command {
        ControlApiCommand::Default => match run_default() {
            Ok(()) => ControlApiReply::Ok(None),
            Err(err) => ControlApiReply::Err(err),
        },
        ControlApiCommand::Set { name, value } => match set_var(&name, &value) {
            Ok(()) => ControlApiReply::Ok(None),
            Err(msg) => ControlApiReply::Err(ControlApiError::ProjectVarError(msg)),
        },
        ControlApiCommand::Get { name } => match get_var(&name) {
            Ok(value) => ControlApiReply::Ok(Some(value)),
            Err(msg) => ControlApiReply::Err(ControlApiError::ProjectVarError(msg)),
        },
    }
}

// ---------------------------------------------------------------------------
// The craftctl socket server
// ---------------------------------------------------------------------------

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};

/// Captured output from a completed scriptlet.
pub struct ScriptletOutput {
    pub status: std::process::ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Serve craftctl requests on `socket_path` until the scriptlet process
/// exits. Mirrors the Python select() pump: one connection at a time,
/// one request per connection, replies OK/ERR per the protocol, while
/// forwarding and capturing the child's output streams.
#[allow(clippy::too_many_arguments)]
pub fn start_craftctl_server(
    socket_path: &std::path::Path,
    part_name: &str,
    scriptlet_name: &str,
    stdout_fd: Option<i32>,
    stderr_fd: Option<i32>,
    process: &mut dyn FnMut() -> std::process::Command,
    set_var: &mut dyn FnMut(&str, &str) -> Result<(), String>,
    get_var: &mut dyn FnMut(&str) -> Result<String, String>,
    run_default: &mut dyn FnMut() -> Result<(), ControlApiError>,
) -> std::io::Result<ScriptletOutput> {
    let listener = UnixListener::bind(socket_path)?;
    listener.set_nonblocking(true)?;
    let mut child = process().spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let stdout_reader = std::thread::spawn(move || read_and_forward(stdout, stdout_fd, false));
    let stderr_reader = std::thread::spawn(move || read_and_forward(stderr, stderr_fd, true));

    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                serve_connection(
                    stream,
                    part_name,
                    scriptlet_name,
                    set_var,
                    get_var,
                    run_default,
                );
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(err) => return Err(err),
        }
    };
    let stdout = stdout_reader
        .join()
        .map_err(|_| std::io::Error::other("stdout reader panicked"))??;
    let stderr = stderr_reader
        .join()
        .map_err(|_| std::io::Error::other("stderr reader panicked"))??;
    Ok(ScriptletOutput {
        status,
        stdout,
        stderr,
    })
}

fn read_and_forward<R: std::io::Read>(
    mut reader: R,
    destination: Option<i32>,
    error: bool,
) -> std::io::Result<Vec<u8>> {
    let mut captured = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        captured.extend_from_slice(&buffer[..count]);
        if destination == Some(-3) {
            continue;
        }
        if let Some(fd) = destination {
            let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
            let mut file = std::fs::File::from(borrowed.try_clone_to_owned()?);
            file.write_all(&buffer[..count])?;
        } else if error {
            std::io::stderr().write_all(&buffer[..count])?;
        } else {
            std::io::stdout().write_all(&buffer[..count])?;
        }
    }
    if destination == Some(-3) {
        Ok(Vec::new())
    } else {
        Ok(captured)
    }
}

fn serve_connection(
    mut stream: UnixStream,
    part_name: &str,
    scriptlet_name: &str,
    set_var: &mut dyn FnMut(&str, &str) -> Result<(), String>,
    get_var: &mut dyn FnMut(&str) -> Result<String, String>,
    run_default: &mut dyn FnMut() -> Result<(), ControlApiError>,
) {
    // Mirror the Python pump: one reply per received chunk (the client
    // sends its whole JSON in one send; 1024-byte reads match recv()).
    let mut buf = [0u8; 1024];
    loop {
        let n = match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let payload = String::from_utf8_lossy(&buf[..n]).into_owned();
        let reply = process_api_command(&payload, set_var, get_var, run_default);
        let text = match reply {
            ControlApiReply::Ok(_) => reply.encode(),
            ControlApiReply::Err(_) => reply.encode_with_context(scriptlet_name, part_name),
        };
        if stream.write_all(text.as_bytes()).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_generation_matches_python() {
        // Byte-compatible with _create_and_run_script's file contents.
        let script = create_script(&["echo one".to_string(), "make install".to_string()], None);
        assert_eq!(
            script,
            "#!/bin/bash\nset -euo pipefail\nset -x\necho one\nmake install\n"
        );

        let script = create_script(
            &["echo one".to_string()],
            Some(std::path::Path::new("/tmp/env.sh")),
        );
        assert_eq!(
            script,
            "#!/bin/bash\nset -euo pipefail\nsource /tmp/env.sh\nset -x\necho one\n"
        );
    }

    #[test]
    fn parse_control_api_calls() {
        assert_eq!(
            parse_control_api_call(r#"{"function": "default", "args": []}"#).unwrap(),
            ControlApiCommand::Default
        );
        assert_eq!(
            parse_control_api_call(r#"{"function": "set", "args": ["myvar=42"]}"#).unwrap(),
            ControlApiCommand::Set {
                name: "myvar".to_string(),
                value: "42".to_string()
            }
        );
        assert_eq!(
            parse_control_api_call(r#"{"function": "get", "args": ["myvar"]}"#).unwrap(),
            ControlApiCommand::Get {
                name: "myvar".to_string()
            }
        );

        assert!(matches!(
            parse_control_api_call("{not json}"),
            Err(ControlApiError::InvalidJson { .. })
        ));
        assert!(matches!(
            parse_control_api_call(r#"{"function": "default", "args": ["x"]}"#),
            Err(ControlApiError::InvalidArguments(_))
        ));
        assert!(matches!(
            parse_control_api_call(r#"{"function": "set", "args": ["novalue"]}"#),
            Err(ControlApiError::WantKeyValue)
        ));
        assert!(matches!(
            parse_control_api_call(r#"{"function": "bogus", "args": []}"#),
            Err(ControlApiError::InvalidCommand(_))
        ));
        assert!(matches!(
            parse_control_api_call(r#"{"args": []}"#),
            Err(ControlApiError::MissingAttribute(_))
        ));
    }

    #[test]
    fn reply_encoding_matches_protocol() {
        assert_eq!(ControlApiReply::Ok(None).encode(), "OK\n");
        assert_eq!(ControlApiReply::Ok(Some("val".into())).encode(), "OK val\n");
        // Verified against Python: the ERR line is str(error), the full
        // InvalidControlAPICall brief plus its resolution.
        let err = ControlApiError::InvalidCommand("bogus".into());
        let reply = ControlApiReply::Err(err);
        assert_eq!(
            reply.encode_with_context("override-build", "p"),
            "ERR 'override-build' in part 'p' executed an invalid control API call: invalid command 'bogus'.\nReview the scriptlet and make sure it's correct.\n"
        );
    }

    #[test]
    fn api_command_dispatch() {
        let reply = process_api_command(
            r#"{"function": "set", "args": ["myvar=42"]}"#,
            &mut |name, value| {
                assert_eq!((name, value), ("myvar", "42"));
                Ok(())
            },
            &mut |_| panic!("get should not be called"),
            &mut || Ok(()),
        );
        assert_eq!(reply, ControlApiReply::Ok(None));

        let reply = process_api_command(
            r#"{"function": "get", "args": ["myvar"]}"#,
            &mut |_, _| panic!("set should not be called"),
            &mut |name| {
                assert_eq!(name, "myvar");
                Ok("42".to_string())
            },
            &mut || Ok(()),
        );
        assert_eq!(reply, ControlApiReply::Ok(Some("42".to_string())));

        let reply = process_api_command(
            r#"{"function": "set", "args": ["myvar=42"]}"#,
            &mut |_, _| Err("variable 'myvar' can be set only once".to_string()),
            &mut |_| Ok(String::new()),
            &mut || Ok(()),
        );
        match reply {
            ControlApiReply::Err(ControlApiError::ProjectVarError(msg)) => {
                assert_eq!(msg, "variable 'myvar' can be set only once")
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn shim_preamble_matches_python_layout() {
        let preamble = craftctl_shim_preamble(
            &["echo hi".to_string(), "make".to_string()],
            "override-build",
            None,
        );
        let expected = "__craftctl_default() {\n    echo hi\n    make\n}\nexport -f __craftctl_default\n\ncraftctl() {\n    if [ \"$#\" -eq 1 ] && [ \"$1\" = \"default\" ]; then\n        if ! bash -euo pipefail -c \"__craftctl_default\"; then\n            (set +x; echo \"__CRAFTCTL_DEFAULT_FAILED__\" >&2)\n            return 1\n        fi\n    else\n        echo \"Error: craftctl ${1-} cannot be used in override-build\" >&2\n        return 1\n    fi\n}\nexport -f craftctl\n";
        assert_eq!(preamble, expected);
    }
}
