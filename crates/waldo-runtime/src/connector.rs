//! What a connector is: how Waldo runs a task on an AI the person already has.
//!
//! Waldo starts the AI's own command, installed by the person and unmodified,
//! gives it Waldo's MCP server, and reads what it prints. The command holds
//! its own login. Waldo never reads, stores, or passes a login token.
//!
//! One [`Connector`] holds all there is to know about one AI, and each file in
//! `connector/` is one of them. To add yours, copy `connector/example.rs` and
//! put it in [`ADDED`]. An AI that speaks the Agent Client Protocol needs no
//! code: list it in `~/.waldo/harnesses.json`. See `docs/connectors.md`.

use crate::harness::{Ev, Reader, Server, Task, Thinking};
use std::path::{Path, PathBuf};
use std::process::Command;

pub mod agy;
pub mod claude;
pub mod codex;
#[cfg(test)]
pub mod example;

/// Connectors that need nothing else in Waldo. Waldo looks for each one's
/// command, and shows it with the other AIs when it is there and signed in.
/// It runs when the person picks it.
pub static ADDED: &[&Connector] = &[
    #[cfg(test)]
    &example::CONNECTOR,
];

/// One AI. Fields left out of yours come from [`Connector::BASE`].
pub struct Connector {
    // ---- Its words for the person ----
    /// Its word in `waldo use` and `--with`, and in saved settings.
    pub id: &'static str,
    /// The names a person might type for it, in lower case. The id is one.
    pub names: &'static [&'static str],
    /// The short name people know it by, as in "ChatGPT".
    pub brand: &'static str,
    /// The program that runs, as in "Codex".
    pub name: &'static str,
    /// The plan that pays, as in "on your Claude plan".
    pub plan: &'static str,
    /// Where to get it.
    pub install_url: &'static str,
    /// How to sign in, in a sentence.
    pub sign_in: &'static str,
    /// What to do when it is installed and signed out, for a person who may
    /// never have opened a terminal.
    pub signed_out: &'static str,

    // ---- Its command ----
    /// The command, as its maker ships it. Empty: it has none.
    pub command: &'static str,
    /// Environment variables that name the command outright.
    pub path_vars: &'static [&'static str],
    /// Environment variables a run must not see. An API key in the shell would
    /// bill the person's API account and not use their plan.
    pub drop_env: &'static [&'static str],

    // ---- Is it signed in? ----
    /// What to pass the command to ask. Empty: it cannot say.
    pub status_args: &'static [&'static str],
    /// Reads the answer: what it printed to stdout, then stdout and stderr.
    pub login: fn(&str, &str) -> Login,
    /// What to tell the person, from the words of a run that failed. None
    /// when the words say enough.
    pub trouble: fn(&str) -> Option<&'static str>,

    // ---- One run ----
    /// Readies a run, and returns the folder it starts in.
    pub prepare: fn(&Path, &Server) -> Result<PathBuf, String>,
    /// Adds a run's arguments to the command. Its folder and its environment
    /// are set after this.
    pub build: fn(&mut Command, &Turn),
    /// Turns one line of its output into events.
    pub read: fn(&mut Reader, &str) -> Vec<Ev>,
    /// Its runs leave no session of their own on disk, so there is none to carry
    /// on. A follow-up gets the earlier words from Waldo instead.
    pub forgets: bool,
}

/// One turn of a task, as [`Connector::build`] gets it.
#[derive(Clone, Copy)]
pub struct Turn<'a> {
    pub task: &'a Task<'a>,
    pub thinking: Option<Thinking>,
    /// Waldo's MCP server, for the AI to start.
    pub server: &'a Server<'a>,
    /// The folder from [`Connector::prepare`].
    pub dir: &'a Path,
}

/// What an AI's own command says about its login. Waldo asks the command and
/// never looks at the login itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Login {
    In,
    /// Installed, and signed out. What to do about it, in words for a person.
    Out(String),
    /// It did not say: an older version, or it did not answer in time.
    Unsure,
}

impl Login {
    pub(crate) fn known(&self) -> Option<bool> {
        match self {
            Login::In => Some(true),
            Login::Out(_) => Some(false),
            Login::Unsure => None,
        }
    }
}

impl Connector {
    /// Defaults for what a connector leaves out.
    pub const BASE: Connector = Connector {
        id: "",
        names: &[],
        brand: "",
        name: "",
        plan: "",
        install_url: "",
        sign_in: "",
        signed_out: "",
        command: "",
        path_vars: &[],
        drop_env: &[],
        status_args: &[],
        login: |_, _| Login::Unsure,
        trouble: |_| None,
        prepare: |_, _| Ok(work_dir()),
        build: |_, _| {},
        read: |_, _| Vec::new(),
        forgets: false,
    };

    /// The command, where its installers put it. An app started from the Dock
    /// has no shell PATH, so the usual install places are tried too.
    pub fn find(&self) -> Option<PathBuf> {
        if self.command.is_empty() {
            return None;
        }
        self.path_vars
            .iter()
            .find_map(|key| std::env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from))
            .or_else(|| crate::discovery::find_binary(self.command))
    }

    /// The command for one headless run, with Waldo's tools, on the person's
    /// own plan. Every connector's run goes through here, so none can keep a
    /// variable it says it drops.
    #[allow(clippy::disallowed_methods)] // the agent is a separate process by design
    pub fn run(&self, bin: &Path, turn: &Turn) -> Command {
        let mut cmd = Command::new(bin);
        crate::env::sanitize_command(&mut cmd);
        (self.build)(&mut cmd, turn);
        cmd.current_dir(turn.dir);
        for key in self.drop_env {
            cmd.env_remove(key);
        }
        cmd
    }
}

/// The connector in [`ADDED`] that goes by this name.
pub fn added(word: &str) -> Option<&'static Connector> {
    let word = word.trim().to_lowercase().replace(' ', "-");
    ADDED.iter().copied().find(|c| c.id == word || c.names.contains(&word.as_str()))
}

/// A task in words that no command can read as an option. For a command that
/// has no `--` in the place it takes the task.
pub(crate) fn as_words(task: &str) -> String {
    if task.trim_start().starts_with('-') {
        format!("Task: {task}")
    } else {
        task.to_string()
    }
}

pub(crate) fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into())
}

/// Waldo's own folder for runs, with nothing of the person's in it. It goes when
/// the session ends, unless an AI put something there.
pub(crate) fn work_dir() -> PathBuf {
    let dir = crate::state::run_dir().join("work");
    crate::state::make_private_dir(&dir);
    if dir.is_dir() {
        dir
    } else {
        home()
    }
}

/// Removes what Waldo made for the runs of a session. A folder with something
/// else in it stays: that is what the person asked an AI to make.
pub fn clear_run_folders() {
    agy::clear();
    let _ = std::fs::remove_dir(crate::state::run_dir().join("work"));
}

// ---- AIs with no run of their own here -------------------------------------

/// OpenCode runs over the Agent Client Protocol. See [`crate::acp`].
pub static OPENCODE: Connector = Connector {
    id: "opencode",
    names: &["opencode", "open-code", "oc"],
    brand: "OpenCode",
    name: "OpenCode",
    plan: "OpenCode",
    command: "opencode",
    path_vars: &["WALDO_OPENCODE"],
    install_url: "https://opencode.ai",
    sign_in: "Install opencode and sign in with opencode auth login.",
    signed_out: "Install opencode and sign in with opencode auth login.",
    ..Connector::BASE
};

// These three run on an API key alone. See [`crate::direct`].

pub static GROK: Connector = Connector {
    id: "grok",
    names: &["grok", "xai", "x.ai", "x-ai"],
    brand: "Grok",
    name: "xAI Grok",
    plan: "xAI key",
    install_url: "https://console.x.ai",
    sign_in: "Set an xAI key with waldo key grok -.",
    signed_out: "Set an xAI key with waldo key grok -.",
    drop_env: &["XAI_API_KEY", "GROK_API_KEY"],
    ..Connector::BASE
};

pub static GROQ: Connector = Connector {
    id: "groq",
    names: &["groq", "groq-cloud", "lpu"],
    brand: "Groq",
    name: "Groq LPU",
    plan: "Groq key",
    install_url: "https://console.groq.com/keys",
    sign_in: "Set a Groq key with waldo key groq -.",
    signed_out: "Set a Groq key with waldo key groq -.",
    drop_env: &["GROQ_API_KEY"],
    ..Connector::BASE
};

pub static OPENROUTER: Connector = Connector {
    id: "openrouter",
    names: &["openrouter", "open-router", "or"],
    brand: "OpenRouter",
    name: "OpenRouter",
    plan: "OpenRouter key",
    install_url: "https://openrouter.ai/keys",
    sign_in: "Set an OpenRouter key with waldo key openrouter -.",
    signed_out: "Set an OpenRouter key with waldo key openrouter -.",
    drop_env: &["OPENROUTER_API_KEY"],
    ..Connector::BASE
};
