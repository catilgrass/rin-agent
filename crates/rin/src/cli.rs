//! Command-line arguments for the `rin` executable.

use std::fmt;
use std::net::IpAddr;

use arg_picker::consts::UNMATCHED;
use arg_picker::macros::arg;
use arg_picker::parselib::{SingleMatcher, seek_single_with};
use arg_picker::value::Flag;
use arg_picker::{
    IntoPicker, Pickable, PickerArg, PickerArgAttr, PickerArgInfo, PickerArgResult, TagPhaseContext,
};
use rin_core::{DEFAULT_HOST, DEFAULT_PORT, WindowStyle};

/// Frontend selected on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frontend {
    /// GPUI window interface.
    Gui,
    /// Terminal interface.
    Tui,
    /// No frontend; only the backend runs.
    Disable,
}

/// Validated command-line settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cli {
    /// Interface to open, or [`Frontend::Disable`] when only the backend runs.
    pub frontend: Frontend,
    /// Whether this process runs the backend.
    pub backend: bool,
    /// Backend listen address.
    pub host: IpAddr,
    /// Backend port.
    pub port: u16,
    /// Whether connections must present the handshake token.
    pub token_auth: bool,
    /// Window frame style override; absent means detect from the machine.
    pub window_style: Option<WindowStyle>,
}

/// Action the command line selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Run the program with the parsed settings.
    Run(Cli),
    /// Print the usage text and exit.
    Help,
}

/// Usage text printed for `-h` and `--help`.
pub const USAGE: &str = include_str!("usage.txt");

/// A command line that cannot be run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError(String);

impl CliError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    fn missing_value(option: &str) -> Self {
        Self::new(format!("`{option}` needs a value"))
    }

    fn invalid_value(option: &str, value: &str, expected: &str) -> Self {
        Self::new(format!(
            "invalid value for `{option}`: `{value}` ({expected})"
        ))
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CliError {}

impl Frontend {
    fn parse(value: &str) -> Result<Self, CliError> {
        match value {
            "gui" => Ok(Self::Gui),
            "tui" => Ok(Self::Tui),
            "disable" => Ok(Self::Disable),
            _ => Err(CliError::invalid_value(
                "--frontend",
                value,
                "expected gui, tui or disable",
            )),
        }
    }
}

/// Value of `--backend` on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendValue {
    /// `true` or `false`: whether this process runs the backend.
    Run(bool),
    /// An IP address: the frontend connects to an external backend there.
    External(IpAddr),
}

impl BackendValue {
    fn parse(value: &str) -> Result<Self, CliError> {
        if value.eq_ignore_ascii_case("true") {
            Ok(Self::Run(true))
        } else if value.eq_ignore_ascii_case("false") {
            Ok(Self::Run(false))
        } else if let Ok(address) = value.parse() {
            Ok(Self::External(address))
        } else {
            Err(CliError::invalid_value(
                "--backend",
                value,
                "expected true, false or an IP address",
            ))
        }
    }
}

/// Shape of `--backend` as written on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendSetting {
    /// Not given; the backend starts beside the default frontend.
    Absent,
    /// Given without a value.
    Bare,
    /// Given an explicit value.
    Value(BackendValue),
}

/// Raw words tagged for one option, keeping absence, a bare option and a value apart.
///
/// `Option<T>` reads absence and a bare option alike as `None`, and a typed value that fails to
/// parse falls back to the default; keeping the words lets the command line reject both instead
/// of starting with a setting other than the one written.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RawValue {
    /// The option was not given.
    Absent,
    /// The option was given without a value.
    Missing,
    /// The option was given this value.
    Value(String),
}

impl<'a> Pickable<'a> for RawValue {
    fn get_attr(flag: &PickerArg<'a, Self>) -> PickerArgAttr {
        PickerArgAttr::positional_or_single(flag)
    }

    fn tag(ctx: TagPhaseContext<'_>) -> Vec<usize> {
        SingleMatcher::tag(ctx)
    }

    fn pick(raw_strs: &[&str]) -> PickerArgResult<Self> {
        Self::pick_with(raw_strs, &PickerArgInfo::new())
    }

    fn pick_with(raw_strs: &[&str], info: &PickerArgInfo<'_>) -> PickerArgResult<Self> {
        if raw_strs.is_empty() {
            return PickerArgResult::Parsed(Self::Absent);
        }
        seek_single_with(raw_strs, info).map_or(PickerArgResult::Parsed(Self::Missing), |value| {
            PickerArgResult::Parsed(Self::Value(value.to_owned()))
        })
    }
}

impl Command {
    /// Parses the command line, excluding the program name.
    ///
    /// # Errors
    ///
    /// Returns an error when an argument is unknown, misses its value or carries a value that
    /// cannot be used.
    pub fn parse(args: &[String]) -> Result<Self, CliError> {
        // UNWRAP: every option returns `Parsed`, whether given or absent, and none is required,
        // so the picker can only produce a value for each slot.
        let (help, frontend, gui, tui, backend, host, port, no_token_auth, window_style, unmatched) =
            args.pick(arg![help: Flag, 'h'])
                .pick(arg![frontend: RawValue])
                .pick(arg![gui: Flag])
                .pick(arg![tui: Flag])
                .pick(arg![backend: RawValue])
                .pick(arg![host: RawValue])
                .pick(arg![port: RawValue])
                .pick(arg![no_token_auth: Flag])
                .pick(arg![window_style: RawValue])
                .pick(&UNMATCHED)
                .unwrap();

        // Asking for help must not fail on the rest of the command line.
        if help.bool() {
            return Ok(Self::Help);
        }

        if let Some(word) = unmatched.iter().next() {
            return Err(CliError::new(format!("no such argument: `{}`", word.raw)));
        }

        let frontend = match frontend {
            RawValue::Absent => None,
            RawValue::Missing => return Err(CliError::missing_value("--frontend")),
            RawValue::Value(value) => Some(Frontend::parse(&value)?),
        };

        let backend = match backend {
            RawValue::Absent => BackendSetting::Absent,
            RawValue::Missing => BackendSetting::Bare,
            RawValue::Value(value) => BackendSetting::Value(BackendValue::parse(&value)?),
        };

        let host = match host {
            RawValue::Absent => default_host(),
            RawValue::Missing => return Err(CliError::missing_value("--host")),
            RawValue::Value(value) => value
                .parse()
                .map_err(|_| CliError::invalid_value("--host", &value, "expected an IP address"))?,
        };

        let port = match port {
            RawValue::Absent => DEFAULT_PORT,
            RawValue::Missing => return Err(CliError::missing_value("--port")),
            RawValue::Value(value) => value
                .parse()
                .map_err(|_| CliError::invalid_value("--port", &value, "expected a port number"))?,
        };

        let window_style = match window_style {
            RawValue::Absent => None,
            RawValue::Missing => return Err(CliError::missing_value("--window-style")),
            RawValue::Value(value) => Some(WindowStyle::named(&value).ok_or_else(|| {
                CliError::invalid_value(
                    "--window-style",
                    &value,
                    "expected windows, mac or tilingwm",
                )
            })?),
        };

        let frontend = select_frontend(frontend, gui.bool(), tui.bool())?;
        let (frontend, backend, external) = resolve(frontend, backend)?;
        let host = external.unwrap_or(host);

        Ok(Self::Run(Cli {
            frontend,
            backend,
            host,
            port,
            token_auth: !no_token_auth.bool(),
            window_style,
        }))
    }
}

fn select_frontend(
    frontend: Option<Frontend>,
    gui: bool,
    tui: bool,
) -> Result<Option<Frontend>, CliError> {
    match (frontend, gui, tui) {
        (_, true, true) => Err(CliError::new("`--gui` and `--tui` are mutually exclusive")),
        (Some(_), true, false) => Err(CliError::new(
            "`--gui` and `--frontend` are mutually exclusive",
        )),
        (Some(_), false, true) => Err(CliError::new(
            "`--tui` and `--frontend` are mutually exclusive",
        )),
        (None, true, false) => Ok(Some(Frontend::Gui)),
        (None, false, true) => Ok(Some(Frontend::Tui)),
        (frontend, false, false) => Ok(frontend),
    }
}

fn resolve(
    frontend: Option<Frontend>,
    backend: BackendSetting,
) -> Result<(Frontend, bool, Option<IpAddr>), CliError> {
    let (frontend, backend, external) = match (frontend, backend) {
        // A bare `--backend` with no frontend named is the backend-only form; beside an explicit
        // frontend it only asks for the backend to run with it.
        (None, BackendSetting::Bare) => (Frontend::Disable, true, None),
        (None, BackendSetting::Absent) => (Frontend::Gui, true, None),
        (None, BackendSetting::Value(BackendValue::Run(backend))) => (Frontend::Gui, backend, None),
        (None, BackendSetting::Value(BackendValue::External(address))) => {
            (Frontend::Gui, false, Some(address))
        }
        (Some(frontend), BackendSetting::Absent | BackendSetting::Bare) => (frontend, true, None),
        (Some(frontend), BackendSetting::Value(BackendValue::Run(backend))) => {
            (frontend, backend, None)
        }
        (Some(frontend), BackendSetting::Value(BackendValue::External(address))) => {
            (frontend, false, Some(address))
        }
    };
    if frontend == Frontend::Disable && !backend {
        let message = if external.is_some() {
            "nothing to run: `--frontend=disable` with an external backend"
        } else {
            "nothing to run: `--frontend=disable` with `--backend=false`"
        };
        return Err(CliError::new(message));
    }
    Ok((frontend, backend, external))
}

fn default_host() -> IpAddr {
    // UNWRAP: `DEFAULT_HOST` is a literal IPv4 address fixed in `rin-core`.
    DEFAULT_HOST.parse().unwrap()
}

#[cfg(test)]
mod tests {
    use super::{Cli, CliError, Command, Frontend, WindowStyle};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    fn parse_command(args: &[&str]) -> Result<Command, CliError> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        Command::parse(&args)
    }

    fn parse(args: &[&str]) -> Result<Cli, CliError> {
        parse_command(args).map(|command| match command {
            Command::Run(cli) => cli,
            Command::Help => panic!("expected a run command"),
        })
    }

    fn defaults(frontend: Frontend, backend: bool) -> Cli {
        Cli {
            frontend,
            backend,
            host: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 4797,
            token_auth: true,
            window_style: None,
        }
    }

    #[test]
    fn help_selects_the_usage_text() {
        assert_eq!(parse_command(&["--help"]), Ok(Command::Help));
        assert_eq!(parse_command(&["-h"]), Ok(Command::Help));
        assert_eq!(
            parse_command(&["--help", "--frontend=web"]),
            Ok(Command::Help)
        );
        assert_eq!(
            parse_command(&["--help", "--gui", "--tui"]),
            Ok(Command::Help)
        );
    }

    #[test]
    fn defaults_to_gui_with_backend() {
        let cli = parse(&[]).expect("parses");
        assert_eq!(cli, defaults(Frontend::Gui, true));
    }

    #[test]
    fn bare_backend_runs_only_the_backend() {
        let cli = parse(&["--backend"]).expect("parses");
        assert_eq!(cli, defaults(Frontend::Disable, true));
    }

    #[test]
    fn bare_backend_keeps_an_explicit_frontend() {
        let cli = parse(&["--backend", "--frontend=gui"]).expect("parses");
        assert_eq!(cli, defaults(Frontend::Gui, true));
    }

    #[test]
    fn backend_accepts_explicit_booleans() {
        let cli = parse(&["--backend=true"]).expect("parses");
        assert_eq!(cli, defaults(Frontend::Gui, true));

        let cli = parse(&["--backend=false"]).expect("parses");
        assert_eq!(cli, defaults(Frontend::Gui, false));

        let cli = parse(&["--backend", "false"]).expect("parses");
        assert_eq!(cli, defaults(Frontend::Gui, false));
    }

    #[test]
    fn backend_address_connects_to_an_external_backend() {
        let cli = parse(&["--backend=10.0.0.5"]).expect("parses");
        assert_eq!(
            cli,
            Cli {
                frontend: Frontend::Gui,
                backend: false,
                host: IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
                port: 4797,
                token_auth: true,
                window_style: None,
            }
        );

        let cli = parse(&["--backend", "::1", "--port", "5000"]).expect("parses");
        assert_eq!(
            cli,
            Cli {
                frontend: Frontend::Gui,
                backend: false,
                host: IpAddr::V6(Ipv6Addr::LOCALHOST),
                port: 5000,
                token_auth: true,
                window_style: None,
            }
        );
    }

    #[test]
    fn frontend_selects_the_interface() {
        let cli = parse(&["--frontend=tui"]).expect("parses");
        assert_eq!(cli, defaults(Frontend::Tui, true));

        let cli = parse(&["--frontend", "disable"]).expect("parses");
        assert_eq!(cli, defaults(Frontend::Disable, true));

        let cli = parse(&["--frontend=tui", "--backend=false"]).expect("parses");
        assert_eq!(cli, defaults(Frontend::Tui, false));
    }

    #[test]
    fn gui_and_tui_select_the_frontend() {
        assert_eq!(
            parse(&["--gui"]).expect("parses"),
            defaults(Frontend::Gui, true)
        );
        assert_eq!(
            parse(&["--tui"]).expect("parses"),
            defaults(Frontend::Tui, true)
        );
        assert_eq!(
            parse(&["--tui", "--backend=false"]).expect("parses"),
            defaults(Frontend::Tui, false)
        );
        assert_eq!(
            parse(&["--gui", "--backend", "10.0.0.5"]).expect("parses"),
            Cli {
                frontend: Frontend::Gui,
                backend: false,
                host: IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
                ..defaults(Frontend::Gui, false)
            }
        );
    }

    #[test]
    fn frontend_selectors_are_mutually_exclusive() {
        for args in [["--gui", "--tui"], ["--tui", "--gui"]] {
            let error = parse(&args).expect_err("rejects");
            assert_eq!(
                error.to_string(),
                "`--gui` and `--tui` are mutually exclusive"
            );
        }

        for args in [["--gui", "--frontend=gui"], ["--frontend=tui", "--gui"]] {
            let error = parse(&args).expect_err("rejects");
            assert_eq!(
                error.to_string(),
                "`--gui` and `--frontend` are mutually exclusive"
            );
        }

        for args in [["--tui", "--frontend=tui"], ["--frontend=gui", "--tui"]] {
            let error = parse(&args).expect_err("rejects");
            assert_eq!(
                error.to_string(),
                "`--tui` and `--frontend` are mutually exclusive"
            );
        }
    }

    #[test]
    fn host_port_and_token_auth_are_applied() {
        let cli = parse(&["--host", "0.0.0.0", "--port=5000", "--no-token-auth"]).expect("parses");
        assert_eq!(
            cli,
            Cli {
                frontend: Frontend::Gui,
                backend: true,
                host: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                port: 5000,
                token_auth: false,
                window_style: None,
            }
        );
    }

    #[test]
    fn window_style_accepts_the_three_names() {
        let cli = parse(&["--window-style", "windows"]).expect("parses");
        assert_eq!(cli.window_style, Some(WindowStyle::Windows));

        let cli = parse(&["--window-style=MAC"]).expect("parses");
        assert_eq!(cli.window_style, Some(WindowStyle::Mac));

        let cli = parse(&["--window-style", "TilingWM"]).expect("parses");
        assert_eq!(cli.window_style, Some(WindowStyle::TilingWm));
    }

    #[test]
    fn nothing_to_run_is_rejected() {
        let error = parse(&["--frontend=disable", "--backend=false"]).expect_err("rejects");
        assert_eq!(
            error.to_string(),
            "nothing to run: `--frontend=disable` with `--backend=false`"
        );

        let error = parse(&["--frontend=disable", "--backend=10.0.0.5"]).expect_err("rejects");
        assert_eq!(
            error.to_string(),
            "nothing to run: `--frontend=disable` with an external backend"
        );
    }

    #[test]
    fn unknown_arguments_are_rejected() {
        let error = parse(&["--verbose"]).expect_err("rejects");
        assert_eq!(error.to_string(), "no such argument: `--verbose`");
    }

    #[test]
    fn missing_values_are_rejected() {
        let error = parse(&["--frontend"]).expect_err("rejects");
        assert_eq!(error.to_string(), "`--frontend` needs a value");

        let error = parse(&["--frontend", "--port", "5000"]).expect_err("rejects");
        assert_eq!(error.to_string(), "`--frontend` needs a value");

        let error = parse(&["--host"]).expect_err("rejects");
        assert_eq!(error.to_string(), "`--host` needs a value");

        let error = parse(&["--port"]).expect_err("rejects");
        assert_eq!(error.to_string(), "`--port` needs a value");

        let error = parse(&["--window-style"]).expect_err("rejects");
        assert_eq!(error.to_string(), "`--window-style` needs a value");
    }

    #[test]
    fn invalid_values_are_rejected() {
        let error = parse(&["--frontend=web"]).expect_err("rejects");
        assert_eq!(
            error.to_string(),
            "invalid value for `--frontend`: `web` (expected gui, tui or disable)"
        );

        let error = parse(&["--backend=maybe"]).expect_err("rejects");
        assert_eq!(
            error.to_string(),
            "invalid value for `--backend`: `maybe` (expected true, false or an IP address)"
        );

        let error = parse(&["--host=nope"]).expect_err("rejects");
        assert_eq!(
            error.to_string(),
            "invalid value for `--host`: `nope` (expected an IP address)"
        );

        let error = parse(&["--port=70000"]).expect_err("rejects");
        assert_eq!(
            error.to_string(),
            "invalid value for `--port`: `70000` (expected a port number)"
        );

        let error = parse(&["--window-style=gnome"]).expect_err("rejects");
        assert_eq!(
            error.to_string(),
            "invalid value for `--window-style`: `gnome` (expected windows, mac or tilingwm)"
        );
    }
}
