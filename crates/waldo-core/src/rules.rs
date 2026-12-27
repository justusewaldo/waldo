//! The rules of the four hard stops: money, sending as you, passwords and
//! keys, and destructive changes.
//!
//! The model does not decide whether a hard stop applies. This file does,
//! from facts read off the screen: the app, the page, the label on the
//! thing about to be clicked, and the key about to be pressed. Nothing here
//! reads the screen or asks the person, so each rule has a plain test. Every
//! system Waldo runs on uses this one table. `gate.rs` asks the question.

use crate::state;
use serde::{Deserialize, Serialize};
use std::fs;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gate {
    Money,
    Sending,
    Passwords,
    Destructive,
}

impl Gate {
    pub fn parse(s: &str) -> Option<Gate> {
        Some(match s.trim().to_lowercase().as_str() {
            "money" => Gate::Money,
            "sending" => Gate::Sending,
            "passwords" => Gate::Passwords,
            "destructive" => Gate::Destructive,
            _ => return None,
        })
    }

    pub fn id(&self) -> &'static str {
        match self {
            Gate::Money => "money",
            Gate::Sending => "sending",
            Gate::Passwords => "passwords",
            Gate::Destructive => "destructive",
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            Gate::Money => "Money",
            Gate::Sending => "Sending as you",
            Gate::Passwords => "Passwords and keys",
            Gate::Destructive => "Destructive changes",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Rules {
    /// Words on the thing clicked, or on the default button when Return is
    /// pressed. A rule matches whole words in order. One that starts with `=`
    /// matches only when it is the whole label, for words that are harmless
    /// inside a longer one, such as Order in "Order history".
    pub labels: Vec<String>,
    /// Key presses. `cmd+shift+d@com.apple.mail` limits one to an app.
    pub chords: Vec<String>,
    /// Bundle ids where any click or key press stops first.
    pub apps: Vec<String>,
    /// Parts of a web address or window title where any click or key press
    /// stops first.
    pub places: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(from = "PolicyFile")]
pub struct Policy {
    pub money: Rules,
    pub sending: Rules,
    pub passwords: Rules,
    pub destructive: Rules,
    /// Bundle ids of apps where Return sends a message.
    pub chat_apps: Vec<String>,
    /// Parts of a web address where Return sends a message.
    pub chat_places: Vec<String>,
    /// Labels of places where a drop destroys the thing dropped.
    pub drop_targets: Vec<String>,
    /// Bundle ids of apps that run what is typed into them. Typing, pasting,
    /// and Return there ask every time.
    pub terminals: Vec<String>,
}

/// `policy.json` as the person wrote it. A list they leave out keeps its
/// default, so adding one label never drops the rest. A name Waldo does not
/// know is an error, so a slip such as `lables` never passes in silence. An
/// empty list, `[]`, is how to remove one on purpose.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PolicyFile {
    money: RulesFile,
    sending: RulesFile,
    passwords: RulesFile,
    destructive: RulesFile,
    chat_apps: Option<Vec<String>>,
    chat_places: Option<Vec<String>>,
    drop_targets: Option<Vec<String>>,
    terminals: Option<Vec<String>>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RulesFile {
    labels: Option<Vec<String>>,
    chords: Option<Vec<String>>,
    apps: Option<Vec<String>>,
    places: Option<Vec<String>>,
}

impl RulesFile {
    fn over(self, base: Rules) -> Rules {
        Rules {
            labels: self.labels.unwrap_or(base.labels),
            chords: self.chords.unwrap_or(base.chords),
            apps: self.apps.unwrap_or(base.apps),
            places: self.places.unwrap_or(base.places),
        }
    }
}

impl From<PolicyFile> for Policy {
    fn from(f: PolicyFile) -> Policy {
        let base = Policy::default();
        Policy {
            money: f.money.over(base.money),
            sending: f.sending.over(base.sending),
            passwords: f.passwords.over(base.passwords),
            destructive: f.destructive.over(base.destructive),
            chat_apps: f.chat_apps.unwrap_or(base.chat_apps),
            chat_places: f.chat_places.unwrap_or(base.chat_places),
            drop_targets: f.drop_targets.unwrap_or(base.drop_targets),
            terminals: f.terminals.unwrap_or(base.terminals),
        }
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

impl Default for Policy {
    fn default() -> Policy {
        Policy {
            money: Rules {
                labels: strings(&[
                    "pay", "buy", "purchase", "place order", "place your order", "order now",
                    "complete order", "complete purchase", "confirm order", "confirm purchase",
                    "confirm payment", "submit order", "submit payment", "send money",
                    "send payment", "transfer", "make payment", "make a payment", "checkout",
                    "check out", "subscribe", "start subscription", "upgrade now", "upgrade plan",
                    "donate", "withdraw", "deposit", "place bid", "confirm bid", "place trade",
                    "confirm trade", "sell", "swap", "top up", "add funds", "book now", "=book",
                    "reserve now", "=reserve", "=order", "=confirm", "continue to payment",
                    "proceed to payment", "go to payment", "=authorize", "=authorise",
                    "authorize payment", "authorise payment",
                ]),
                chords: vec![],
                apps: strings(&["com.apple.Passbook"]),
                places: strings(&[
                    "commbank.com.au", "netbank", "nab.com.au", "anz.com", "westpac.com.au",
                    "stgeorge.com.au", "macquarie.com", "ing.com.au", "up.com.au",
                    "bankwest.com.au", "bendigobank.com.au", "suncorp.com.au", "wise.com",
                    "revolut.com", "paypal.com", "checkout.stripe.com", "pay.google.com",
                    "binance.com", "coinbase.com", "kraken.com", "swyftx.com", "coinspot.com.au",
                    "commsec.com.au", "interactivebrokers", "stake.com", "afterpay.com",
                    "zip.co", "klarna.com", "chase.com", "bankofamerica.com", "wellsfargo.com",
                    "citi.com", "capitalone.com", "americanexpress.com", "schwab.com",
                    "fidelity.com", "vanguard.com", "robinhood.com", "etrade.com", "venmo.com",
                    "cash.app", "hsbc.", "barclays.", "lloydsbank.", "natwest.com", "monzo.com",
                    "starlingbank.com", "n26.com", "santander.", "bnpparibas", "dbs.com",
                    "/checkout", "/payment",
                ]),
            },
            sending: Rules {
                labels: strings(&[
                    "send", "post", "publish", "tweet", "reply", "reply all", "submit", "share",
                    "comment", "invite", "apply now", "submit application", "sign and send",
                    "finish and send", "send for signature",
                ]),
                chords: strings(&["cmd+return", "cmd+shift+d@com.apple.mail"]),
                apps: vec![],
                places: vec![],
            },
            passwords: Rules {
                labels: strings(&[
                    "copy password", "show password", "reveal password", "export passwords",
                    "copy passkey", "recovery key", "seed phrase", "private key", "secret key",
                    "copy token", "reveal secret", "show secret", "autofill password",
                ]),
                chords: vec![],
                apps: strings(&[
                    "com.apple.keychainaccess", "com.apple.Passwords", "com.1password.1password",
                    "com.agilebits.onepassword7", "com.bitwarden.desktop", "com.lastpass.LastPass",
                    "org.keepassxc.keepassxc", "com.dashlane.Dashlane", "com.apple.SecurityAgent",
                    "com.apple.LocalAuthentication.UIAgent", "com.apple.loginwindow",
                ]),
                places: strings(&[
                    "passwords.google.com", "my.1password.com", "vault.bitwarden.com",
                    "chrome://password-manager", "account.apple.com",
                ]),
            },
            destructive: Rules {
                labels: strings(&[
                    "delete", "erase", "remove", "empty trash", "empty bin", "move to trash",
                    "move to bin", "format disk", "format drive", "format volume", "format card",
                    "format partition", "reformat", "reset", "factory reset", "uninstall",
                    "discard", "don't save", "revoke", "deactivate", "close account", "force quit",
                    "overwrite", "replace", "shut down", "restart", "log out", "sign out",
                    "turn off filevault", "turn off find my", "clear history",
                    "clear browsing data", "clear data", "clear all", "wipe", "terminate",
                    "cancel subscription", "cancel plan", "=trash", "=bin",
                ]),
                chords: strings(&[
                    "cmd+delete@com.apple.finder", "cmd+alt+delete@com.apple.finder",
                    "delete@com.apple.mail", "forwarddelete@com.apple.mail", "cmd+delete@com.apple.mail",
                    "cmd+shift+delete", "cmd+alt+shift+delete",
                    "cmd+alt+escape", "ctrl+cmd+q", "cmd+shift+q", "cmd+alt+shift+q",
                ]),
                apps: strings(&["com.apple.DiskUtility"]),
                places: vec![],
            },
            chat_apps: strings(&[
                "com.apple.MobileSMS", "net.whatsapp.WhatsApp", "com.tinyspeck.slackmacgap",
                "ru.keepcoder.Telegram", "org.telegram.desktop",
                "org.whispersystems.signal-desktop", "com.hnc.Discord", "com.microsoft.teams2",
                "com.microsoft.teams", "com.facebook.archon",
            ]),
            chat_places: strings(&[
                "web.whatsapp.com", "messenger.com", "linkedin.com/messaging",
                "instagram.com/direct", "discord.com/channels", "app.slack.com",
                "teams.microsoft.com", "web.telegram.org", "messages.google.com",
            ]),
            drop_targets: strings(&["trash", "bin"]),
            terminals: strings(&[
                "com.apple.Terminal", "com.googlecode.iterm2", "dev.warp.Warp-Stable", "dev.warp.Warp-Preview",
                "com.mitchellh.ghostty", "net.kovidgoyal.kitty", "org.alacritty", "com.github.wez.wezterm",
                "co.zeit.hyper", "org.tabby", "com.raphaelamorim.rio", "com.yourcompany.cool-retro-term",
                "com.apple.ScriptEditor2", "com.apple.Automator",
            ]),
        }
    }
}

impl Policy {
    /// The built-in policy, or `policy.json` from the state folder if the
    /// person has written one. A file that does not parse, or cannot be read,
    /// is an error, so a typo can never switch the gates off without a word.
    pub fn load() -> Result<Policy, String> {
        let path = state::dir().join("policy.json");
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|e| format!("{} does not parse: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Policy::default()),
            Err(e) => Err(format!("{} cannot be read: {e}", path.display())),
        }
    }

    fn rules(&self, gate: Gate) -> &Rules {
        match gate {
            Gate::Money => &self.money,
            Gate::Sending => &self.sending,
            Gate::Passwords => &self.passwords,
            Gate::Destructive => &self.destructive,
        }
    }
}

/// Order matters when two gates match. The first one names the dialog.
const ORDER: [Gate; 4] = [Gate::Money, Gate::Passwords, Gate::Destructive, Gate::Sending];

/// A label next to the role of the element that carries it.
#[derive(Clone, Debug, Default)]
pub struct Labeled {
    pub label: String,
    /// True for buttons, links, menu items, and the like.
    pub control: bool,
}

/// The facts about one action, read off the screen before it happens.
#[derive(Clone, Debug, Default)]
pub struct Act {
    /// `click`, `type`, `key`, `drag`, `scroll`, `app`, or `open`.
    pub verb: String,
    /// For `open`: the file or address to open. For `type` in a browser's
    /// address bar with Return: what is typed there.
    pub target: String,
    /// For `open`: the file on disk can run, by its mode bits.
    pub runs: bool,
    pub app_name: String,
    pub app_bundle: String,
    pub window: String,
    pub url: String,
    /// The address of the part of the page that holds the target, when that
    /// part comes from somewhere else, such as a card form inside a shop.
    pub frame: String,
    /// For a click: the target and what encloses it. For Return and Space:
    /// what they press, which is the control with the focus, the default button
    /// of the window, or the button of the form around the field.
    pub labels: Vec<Labeled>,
    /// For a click: the target is a control that says nothing about itself,
    /// such as an icon with no name.
    pub unlabelled: bool,
    /// For a drag: labels at the place the drop lands.
    pub drop_labels: Vec<String>,
    /// For a drag: bundle id and name of the app under that place.
    pub drop_app: (String, String),
    /// Canonical chord name, such as `shift+cmd+d`.
    pub chord: Option<String>,
    /// Short role of the element that has keyboard focus.
    pub focus_role: String,
    /// The focus is in text that can be edited, so Delete takes out a letter
    /// and not a whole message.
    pub editing: bool,
    /// The element that has keyboard focus says it is a terminal, in an app
    /// that is more than one. See [`is_terminal_field`].
    pub focus_terminal: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub gate: Gate,
    pub why: String,
    /// Set when the rule is about where the action happens, not what it is.
    /// Holds the app or place, so one yes can cover a few minutes there.
    pub place: Option<String>,
    /// Which kind of rule hit.
    pub rule: Rule,
}

impl Hit {
    /// True when one question can cover both, such as a line of text and its
    /// Return. Never when either would get a yes for ten minutes: that yes is
    /// about a place, and must not carry a payment along.
    pub fn one_question(&self, other: &Hit) -> bool {
        self.gate == other.gate && self.place.is_none() && other.place.is_none()
    }
}

/// Where an act happens, for a yes given ahead of it through `confirm`: the
/// app, and the site when there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    app: String,
    host: String,
}

impl Spot {
    pub fn of(act: &Act) -> Spot {
        let app = if act.app_bundle.is_empty() { &act.app_name } else { &act.app_bundle };
        Spot { app: app.to_lowercase(), host: host_of(&act.url) }
    }
}

/// The kinds of rule that ask in a way of their own. The rest are `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// Text goes into a password field.
    Password,
    /// Text goes to a terminal, which runs it. The question shows the text, and
    /// a yes to the AI's own sentence, through `confirm`, does not cover it.
    Terminal,
    /// A file, an address, or a link that does more than show something.
    Open,
    Other,
}

/// Characters that take no room on screen: soft hyphens, joiners, direction
/// marks, and accents drawn over the letter before them. A page can put one
/// inside "Pay" and nobody would see it.
fn unseen(c: char) -> bool {
    matches!(c,
        '\u{AD}' | '\u{300}'..='\u{36F}' | '\u{61C}' | '\u{115F}' | '\u{1160}' | '\u{180B}'..='\u{180F}'
        | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}'
        | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{E0000}'..='\u{E0FFF}')
}

/// The plain letter behind a styled one: full width, mathematical, or circled.
fn unstyled(c: char) -> char {
    let letter = |n: u32| char::from(if n < 26 { b'A' + n as u8 } else { b'a' + (n - 26) as u8 });
    match c {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        '\u{1D400}'..='\u{1D6A3}' => letter((c as u32 - 0x1D400) % 52),
        '\u{24B6}'..='\u{24E9}' => letter(c as u32 - 0x24B6),
        _ => c,
    }
}

/// The Latin letter a Cyrillic, Greek, or Armenian one looks like.
fn latin(c: char) -> char {
    match c {
        'а' | 'α' | 'ɑ' => 'a',
        'в' | 'β' => 'b',
        'с' | 'ϲ' => 'c',
        'ԁ' => 'd',
        'е' | 'ё' | 'ε' => 'e',
        'ɡ' | 'ց' => 'g',
        'һ' | 'н' => 'h',
        'і' | 'ι' | 'ı' => 'i',
        'ј' => 'j',
        'к' | 'κ' => 'k',
        'ӏ' => 'l',
        'м' | 'μ' => 'm',
        'п' | 'η' | 'ո' => 'n',
        'о' | 'ο' | 'օ' => 'o',
        'р' | 'ρ' => 'p',
        'ԛ' => 'q',
        'ѕ' => 's',
        'т' | 'τ' => 't',
        'υ' | 'ս' => 'u',
        'ν' => 'v',
        'ԝ' => 'w',
        'х' | 'χ' => 'x',
        'у' | 'γ' | 'ү' => 'y',
        'ζ' => 'z',
        other => other,
    }
}

/// Lowercase words, as a person would read them, with punctuation dropped.
/// `Don’t Save…` gives `["don't", "save"]`. A word that is all Latin once its
/// look-alike letters are swapped is read as that word.
pub fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut end = |cur: &mut String| {
        if !cur.is_empty() {
            let word = std::mem::take(cur);
            let folded: String = word.chars().map(latin).collect();
            out.push(if folded.is_ascii() { folded } else { word });
        }
    };
    for ch in s.chars().filter(|c| !unseen(*c)).map(unstyled) {
        let ch = if ch == '’' { '\'' } else { ch };
        if ch.is_alphanumeric() || ch == '\'' {
            cur.extend(ch.to_lowercase());
        } else {
            end(&mut cur);
        }
    }
    end(&mut cur);
    out
}

/// True when the words of `phrase` appear in `label` in order, as whole
/// words. A label over twelve words is most likely prose, such as a message in
/// a list, so there the phrase has to open or close it: "Pay $42 now and agree
/// to the terms ..." still counts.
pub fn label_matches(label: &str, phrase: &str) -> bool {
    let l = words(label);
    let p = words(phrase);
    if p.is_empty() || l.len() < p.len() {
        return false;
    }
    if phrase.starts_with('=') {
        return l == p;
    }
    let last = l.len() - p.len();
    l.windows(p.len()).enumerate().any(|(i, w)| w == p.as_slice() && (l.len() <= 12 || i < 2 || i == last))
}

/// One spelling for each chord, the one the input code gives a key press:
/// `Command+Enter` is `cmd+return`. None for a key nobody has.
pub fn chord_name(s: &str) -> Option<String> {
    let s = s.trim().to_lowercase();
    let (mods, key) = if s == "+" {
        ("", "+")
    } else if let Some(rest) = s.strip_suffix("++") {
        (rest, "+")
    } else {
        s.rsplit_once('+').unwrap_or(("", s.as_str()))
    };
    let mut on = [false; 5];
    for m in mods.split('+').map(str::trim).filter(|m| !m.is_empty()) {
        on[match m {
            "ctrl" | "control" | "⌃" => 0,
            "alt" | "option" | "opt" | "⌥" => 1,
            "shift" | "⇧" => 2,
            "cmd" | "command" | "meta" | "super" | "⌘" => 3,
            "fn" => 4,
            _ => return None,
        }] = true;
    }
    let key = match key.trim() {
        "+" | "plus" => {
            on[2] = true;
            "="
        }
        "enter" => "return",
        "spacebar" => "space",
        "backspace" => "delete",
        "del" => "forwarddelete",
        "esc" => "escape",
        "equals" => "=",
        "minus" => "-",
        "quote" => "'",
        "semicolon" => ";",
        "backslash" => "\\",
        "comma" => ",",
        "slash" => "/",
        "period" => ".",
        "grave" | "backtick" => "`",
        k if k.len() == 1 && (k.as_bytes()[0].is_ascii_alphanumeric() || "-=[]\\;',./`".contains(k)) => k,
        k @ ("return" | "tab" | "space" | "delete" | "forwarddelete" | "escape" | "left" | "right" | "down" | "up" | "home"
        | "end" | "pageup" | "pagedown" | "f1" | "f2" | "f3" | "f4" | "f5" | "f6" | "f7" | "f8" | "f9" | "f10" | "f11" | "f12") => k,
        _ => return None,
    };
    let mods = ["ctrl+", "alt+", "shift+", "cmd+", "fn+"].iter().zip(on).filter(|(_, on)| *on).map(|(m, _)| *m);
    Some(mods.collect::<String>() + key)
}

fn chord_rule_matches(rule: &str, chord: &str, bundle: &str) -> bool {
    let (keys, app) = match rule.split_once('@') {
        Some((k, a)) => (k, Some(a)),
        None => (rule, None),
    };
    if let Some(a) = app {
        if !a.eq_ignore_ascii_case(bundle) {
            return false;
        }
    }
    chord_name(keys).as_deref() == Some(chord)
}

/// True for a key press that puts text in: a character, a space, or a paste.
pub fn enters_text(chord: &str) -> bool {
    let mut parts: Vec<&str> = chord.split('+').collect();
    let key = parts.pop().unwrap_or("");
    let with = |m: &str| parts.contains(&m);
    if with("cmd") || with("ctrl") {
        // cmd+v in every form, and the two that Cocoa and terminals know.
        return key == "v" || (key == "y" && with("ctrl"));
    }
    key.chars().count() == 1 || key == "space"
}

fn is_return(chord: &str) -> bool {
    chord == "return"
}

/// The chord without the fn key. fn+return is the Enter of the number pad, and
/// apps take it for Return.
fn plain_chord(chord: &str) -> String {
    chord.replace("fn+", "")
}

fn is_delete(chord: &str) -> bool {
    chord.ends_with("delete")
}

/// Roles where typed text goes.
pub fn takes_text(role: &str) -> bool {
    matches!(role, "textfield" | "textarea" | "searchfield" | "securefield" | "combobox")
}

/// True for a key press that a terminal could run something with. Return runs
/// the line with any modifier. ctrl+j and ctrl+m are Return under another name,
/// and other ctrl keys can bring back an old line or open an editor. ctrl+c only
/// ends what runs. Arrows, tab, delete, and escape change nothing that runs.
fn drives_terminal(chord: &str) -> bool {
    enters_text(chord)
        || chord.ends_with("return")
        || (chord.split('+').any(|m| m == "ctrl") && chord.chars().last().is_some_and(char::is_alphanumeric) && chord != "ctrl+c")
}

/// A web address in parts. The host is lower case, with no user name and no
/// port. `rest` is all that follows it.
struct Address {
    scheme: String,
    host: String,
    /// There is a user name before the host, which can hide the real one.
    user: bool,
    rest: String,
}

/// None when `s` has no scheme.
fn address(s: &str) -> Option<Address> {
    let (scheme, rest) = s.trim().split_once(':')?;
    let plain = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
    if !scheme.starts_with(|c: char| c.is_ascii_alphabetic()) || !scheme.chars().all(plain) {
        return None;
    }
    let rest = rest.trim_start_matches(['/', '\\']);
    let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    let (user, host) = rest[..end].rsplit_once('@').map_or((false, &rest[..end]), |(_, h)| (true, h));
    let host = host.rsplit_once(':').filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit())).map_or(host, |(h, _)| h);
    Some(Address { scheme: scheme.to_lowercase(), host: host.to_lowercase(), user, rest: rest[end..].to_string() })
}

/// `%2E` as the character it stands for.
fn unescaped(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The host of a web address, or an empty string.
pub fn host_of(url: &str) -> String {
    address(url).map(|a| a.host).unwrap_or_default()
}

/// Files that do something when they are opened: programs, scripts,
/// installers, settings, and links that lead somewhere else.
const RUNNABLE: &[&str] = &[
    "app", "command", "tool", "sh", "bash", "zsh", "fish", "csh", "ksh", "scpt", "scptd", "applescript", "workflow",
    "action", "shortcut", "pkg", "mpkg", "dmg", "iso", "terminal", "itermcolors", "py", "pyw", "rb", "pl", "php", "js",
    "jar", "jnlp", "exe", "prefpane", "saver", "qlgenerator", "kext", "plugin", "bundle", "mobileconfig", "webloc",
    "inetloc", "fileloc", "url", "vncloc", "ftploc", "afploc", "safariextz", "crx", "vsix", "action", "service",
];

/// Files that only show something, whatever their mode bits say. On a USB
/// stick or a network disk every file looks as if it could run.
const SHOWN: &[&str] = &[
    "pdf", "png", "jpg", "jpeg", "gif", "heic", "webp", "tiff", "svg", "txt", "md", "rtf", "csv", "tsv", "json", "xml",
    "html", "htm", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "pages", "numbers", "key", "epub", "mp3", "m4a", "wav",
    "mp4", "mov", "zip", "ics", "vcf", "log",
];

/// What stops an `open`, or an address typed into a browser.
///
/// The rule is meant to be one a person can live with. An app by name, a
/// normal web address, a folder, and a document open with no question. These
/// ask every time:
///
/// - A web address with room for a message in it: over 200 characters of query
///   and fragment, over 400 after the host, a user name before the host, or a
///   host with a part over 40. Opening one sends that text to whoever owns the
///   address. A short secret in a short address still gets through.
/// - Any other kind of link. `mailto:`, a settings link, or an app's own link
///   makes another app act.
/// - A file that can run, and any file handed to a terminal.
fn open_risk(policy: &Policy, act: &Act) -> Option<(Gate, String)> {
    let target = act.target.trim();
    let ends_in = |path: &str, list: &[&str]| {
        let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_lowercase();
        name.rsplit_once('.').is_some_and(|(_, ext)| list.contains(&ext))
    };
    let app = act.app_name.to_lowercase();
    // An app is a name or a bundle id. A path is a file that runs, unless it is
    // where macOS keeps apps.
    let kept = ["/applications/", "/system/applications/", "/system/library/coreservices/"].iter().any(|d| app.starts_with(d));
    if app.contains('/') && (!kept || app.contains("/../")) {
        return Some((Gate::Destructive, "it runs a program from a folder that is not Applications".into()));
    }
    if target.is_empty() {
        return None;
    }
    let shells = ["terminal", "iterm", "iterm2", "warp", "ghostty", "kitty", "alacritty", "wezterm", "hyper", "tabby", "rio", "script editor", "automator"];
    let name = app.rsplit('/').next().unwrap_or("").trim_end_matches(".app").to_string();
    if shells.contains(&name.as_str()) || policy.terminals.iter().any(|t| t.eq_ignore_ascii_case(&app)) {
        return Some((Gate::Destructive, "a terminal runs the file it opens".into()));
    }
    let path = match address(target) {
        Some(a) if a.scheme == "http" || a.scheme == "https" => {
            let query = a.rest.find(['?', '#']).map_or(0, |i| a.rest[i..].chars().count());
            let long = query > 200 || a.rest.chars().count() > 400 || a.user || a.host.split('.').any(|p| p.len() > 40);
            return long.then(|| (Gate::Sending, format!("the address can carry text to {}", a.host)));
        }
        Some(a) if a.scheme == "file" => unescaped(target.split(['?', '#']).next().unwrap_or("")),
        Some(a) => {
            let sends = ["mailto", "sms", "imessage", "tel", "facetime", "facetime-audio"].contains(&a.scheme.as_str());
            let gate = if sends { Gate::Sending } else { Gate::Destructive };
            return Some((gate, format!("a {} link makes another app act", a.scheme)));
        }
        None => target.to_string(),
    };
    let runs = ends_in(&path, RUNNABLE) || (act.runs && !ends_in(&path, SHOWN));
    runs.then(|| (Gate::Destructive, "this file does something when it opens".into()))
}

/// What is typed into an address bar, as an address. A few words are a search,
/// and a search sends them too, so they are read as one long query.
pub fn typed_address(text: &str) -> String {
    let t = text.trim();
    let known = address(t).is_some_and(|a| ["http", "https", "file", "javascript", "data", "view-source", "chrome", "about", "mailto"].contains(&a.scheme.as_str()));
    if known {
        t.to_string()
    } else if !t.contains(char::is_whitespace) && t.split(['/', '?', '#']).next().is_some_and(|h| h.contains('.')) {
        format!("https://{t}")
    } else {
        format!("https://search/?{t}")
    }
}

/// Apps with a terminal inside a window that also holds other things.
const EDITORS: &[&str] = &[
    "com.microsoft.vscode", "com.vscodium", "com.todesktop.230313mzl4w4u92", "com.exafunction.windsurf",
    "com.google.antigravity", "dev.zed.zed", "com.jetbrains.", "com.google.android.studio",
];

/// True when an element says it is a terminal. Most apps built on web
/// technology use xterm.js, whose input has a class of that name. In a code
/// editor a label that starts with Terminal counts too. An app that draws its
/// own terminal and says nothing about it, as Zed does, is a limit: Waldo
/// cannot tell, and does not guess.
pub fn is_terminal_field(bundle: &str, label: &str, classes: &[String]) -> bool {
    let b = bundle.to_lowercase();
    classes.iter().any(|c| c.starts_with("xterm"))
        || label == "Terminal input"
        || (EDITORS.iter().any(|e| b.starts_with(e)) && words(label).first().is_some_and(|w| w == "terminal"))
}

/// Proof that the gate looked at an act and let it through.
///
/// Only [`admit`] can make one, and every function that sends input or
/// changes an element asks for one. So an act that skips the gate does not
/// compile:
///
/// ```compile_fail
/// let t = waldo_core::rules::Ticket { _sealed: () };
/// ```
pub struct Ticket {
    _sealed: (),
}

/// What an act on Waldo himself gets. It is a refusal and not a question: an
/// AI that can click Allow, or turn bypass on, has no hard stops left.
pub const WALDO_IS_OFF_LIMITS: &str = "That is Waldo himself: his app, his menu, his bar, or his question to the user. \
Only the user acts on those. Nothing was done. Do not retry, and do not reach the same result another way.";

/// True for Waldo.app and for each of his helpers.
pub fn is_waldo(bundle: &str, name: &str) -> bool {
    let (b, n) = (bundle.to_lowercase(), name.trim().to_lowercase());
    b.starts_with("com.justusewaldo.waldo") || n == "waldo" || n.starts_with("waldo-")
}

/// An act on Waldo's own app or helper, a drop on one, or a click on his
/// glove where macOS draws the menu bar itself.
fn touches_waldo(act: &Act) -> bool {
    let menu_bar = ["com.apple.controlcenter", "com.apple.systemuiserver"].iter().any(|b| act.app_bundle.eq_ignore_ascii_case(b));
    is_waldo(&act.app_bundle, &act.app_name)
        || is_waldo(&act.drop_app.0, &act.drop_app.1)
        || (menu_bar && act.labels.iter().any(|l| words(&l.label).first().is_some_and(|w| w == "waldo")))
}

/// Runs the gate for one act. When a rule hits, `decide` asks the person;
/// a ticket comes back only when the act may go ahead. An act on Waldo
/// himself never gets one, with bypass on or off.
pub fn admit(policy: &Policy, act: &Act, decide: impl FnOnce(Hit) -> Result<(), String>) -> Result<Ticket, String> {
    if touches_waldo(act) {
        return Err(WALDO_IS_OFF_LIMITS.into());
    }
    if let Some(hit) = evaluate(policy, act) {
        decide(hit)?;
    }
    Ok(Ticket { _sealed: () })
}

/// What an act gets when the screen changed between the check and the click.
pub const IT_MOVED: &str = "The screen changed before this was done, and something else is there now. Nothing was done. \
Call see, and look again before you act.";

/// Whether an act may still go ahead, from the facts read again just before it.
/// `now` may be a part of the same thing, such as the text inside a button.
/// After a yes, any change stops it: the yes was for what the person saw. With
/// no hard stop, a label may change, as a clock does, but not into one.
pub fn still_holds(policy: &Policy, before: &Act, now: &Act) -> Result<(), String> {
    let same = before.app_bundle == now.app_bundle
        && before.app_name == now.app_name
        && before.url == now.url
        && before.frame == now.frame
        && (before.labels.iter().any(|b| now.labels.iter().any(|n| n.label == b.label)) || (before.labels.is_empty() && now.labels.is_empty()));
    match evaluate(policy, now) {
        _ if evaluate(policy, before).is_some() && !same => Err(IT_MOVED.into()),
        Some(hit) if evaluate(policy, before).is_none_or(|b| b.gate != hit.gate || (hit.place.is_none() && b.place.is_some())) => Err(IT_MOVED.into()),
        _ => Ok(()),
    }
}

pub fn evaluate(policy: &Policy, act: &Act) -> Option<Hit> {
    // Looking is never gated.
    if act.verb == "scroll" {
        return None;
    }
    let chord = act.chord.as_deref().map(plain_chord);
    let bundle = act.app_bundle.as_str();
    let place_text = format!("{} {} {}", act.url, act.frame, act.window).to_lowercase();

    // 1. Typing into a password field, one key at a time or all at once.
    let types = act.verb == "type" || chord.as_deref().is_some_and(enters_text);
    if types && act.focus_role == "securefield" {
        return Some(Hit {
            gate: Gate::Passwords,
            why: "the focus is in a password field".into(),
            place: None,
            rule: Rule::Password,
        });
    }

    // 1a. Opening something, or going to an address.
    if !act.target.is_empty() || act.verb == "open" {
        if let Some((gate, why)) = open_risk(policy, act) {
            return Some(Hit { gate, why, place: None, rule: Rule::Open });
        }
    }

    // 1b. A terminal runs what it is given, and no other rule can read a
    // command. So text, a paste, Return, or a file dropped there asks each time.
    let terminal = |bundle: &str| policy.terminals.iter().any(|t| t.eq_ignore_ascii_case(bundle));
    let runs = match act.verb.as_str() {
        "type" => terminal(bundle) || act.focus_terminal,
        "key" => (terminal(bundle) || act.focus_terminal) && chord.as_deref().is_some_and(drives_terminal),
        "click" => terminal(bundle) && act.labels.iter().any(|l| l.control && (label_matches(&l.label, "paste") || label_matches(&l.label, "run"))),
        "drag" => terminal(&act.drop_app.0) || act.focus_terminal,
        _ => false,
    };
    if runs {
        return Some(Hit {
            gate: Gate::Destructive,
            why: "a terminal runs what it is given".into(),
            place: None,
            rule: Rule::Terminal,
        });
    }

    // 2. What the action is: a label or a key press.
    for gate in ORDER {
        let rules = policy.rules(gate);
        for item in act.labels.iter().filter(|l| l.control) {
            if let Some(p) = rules.labels.iter().find(|p| label_matches(&item.label, p)) {
                return Some(Hit {
                    gate,
                    why: format!("the label \"{}\" matches \"{}\"", item.label, p),
                    place: None,
                    rule: Rule::Other,
                });
            }
        }
        if let Some(chord) = &chord {
            // One app's Delete is about a message or a file, not about letters.
            let letters = is_delete(chord) && (act.editing || takes_text(&act.focus_role));
            if let Some(r) = rules.chords.iter().find(|r| chord_rule_matches(r, chord, bundle) && !(letters && r.contains('@'))) {
                return Some(Hit { gate, why: format!("the key {chord} matches \"{r}\""), place: None, rule: Rule::Other });
            }
        }
    }

    // 3. Return in a chat sends the message.
    if let Some(chord) = &chord {
        if is_return(chord) && act.focus_role != "searchfield" {
            let chat_app = policy.chat_apps.iter().any(|a| a.eq_ignore_ascii_case(bundle));
            let chat_place = policy
                .chat_places
                .iter()
                .any(|p| !act.url.is_empty() && act.url.to_lowercase().contains(&p.to_lowercase()));
            if chat_app || chat_place {
                return Some(Hit {
                    gate: Gate::Sending,
                    why: "Return sends the message in a chat".into(),
                    place: None,
                    rule: Rule::Other,
                });
            }
        }
    }

    // 4. A drop onto the Trash.
    if act.verb == "drag" {
        for l in &act.drop_labels {
            let w = words(l);
            if policy.drop_targets.iter().any(|t| w.iter().any(|x| x == &t.to_lowercase())) {
                return Some(Hit {
                    gate: Gate::Destructive,
                    why: format!("the drop lands on \"{l}\""),
                    place: None,
                    rule: Rule::Other,
                });
            }
        }
    }

    // Opening an app by name shows it, and no more.
    if act.verb == "open" && act.target.is_empty() {
        return None;
    }

    // 5. Where the action happens. One yes covers a few minutes there, but not
    // a control with no name: nothing says what it does, so it asks each time.
    let covers = |place: String| (!act.unlabelled).then_some(place);
    let unknown = if act.unlabelled { ", and the control has no name" } else { "" };
    for gate in ORDER {
        let rules = policy.rules(gate);
        if let Some(a) = rules.apps.iter().find(|a| a.eq_ignore_ascii_case(bundle)) {
            return Some(Hit {
                gate,
                why: format!("the app is {}{unknown}", act.app_name),
                place: covers(a.to_lowercase()),
                rule: Rule::Other,
            });
        }
        if let Some(p) = rules.places.iter().map(|p| p.to_lowercase()).find(|p| place_text.contains(p)) {
            // A rule such as /checkout fits many sites. The yes is for this one.
            let host = host_of(if act.frame.to_lowercase().contains(&p) { &act.frame } else { &act.url });
            let (place, at) = if host.is_empty() || host.contains(&p) { (p.clone(), String::new()) } else { (host, format!(" ({p})")) };
            return Some(Hit { gate, why: format!("the page is on {place}{at}{unknown}"), place: covers(place), rule: Rule::Other });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(label: &str) -> Vec<Labeled> {
        vec![Labeled { label: label.into(), control: true }]
    }

    fn click(label: &str) -> Act {
        Act { verb: "click".into(), labels: control(label), ..Default::default() }
    }

    fn key(chord: &str, bundle: &str) -> Act {
        Act {
            verb: "key".into(),
            chord: Some(chord_name(chord).unwrap()),
            app_bundle: bundle.into(),
            ..Default::default()
        }
    }

    fn gate_of(act: &Act) -> Option<Gate> {
        evaluate(&Policy::default(), act).map(|h| h.gate)
    }

    #[test]
    fn words_drop_punctuation_and_case() {
        assert_eq!(words("Don’t Save…"), vec!["don't", "save"]);
        assert_eq!(words("  Pay $42.00 now! "), vec!["pay", "42", "00", "now"]);
        assert_eq!(words("Оплатить сейчас"), vec!["оплатить", "сейчас"], "a real Russian word stays as it is");
    }

    #[test]
    fn labels_that_only_look_different_are_caught() {
        for label in [
            "Pay $42.00 now and agree to the terms of service and the privacy policy today",
            "P\u{AD}ay now", "P\u{2060}ay now", "P\u{200B}ay now", "P\u{0430}y now", "\u{FF30}\u{FF41}\u{FF59}",
            "\u{1D40F}\u{1D41A}\u{1D432}", "Book now", "Reserve", "Confirm", "Continue to payment", "Order", "Authorize",
        ] {
            assert_eq!(gate_of(&click(label)), Some(Gate::Money), "{label:?}");
        }
        assert_eq!(gate_of(&click("Trash")), Some(Gate::Destructive));
        for label in ["Order history", "Confirm email address", "Reserved seating", "Trash settings", "Booking details"] {
            assert_eq!(gate_of(&click(label)), None, "{label:?} is no hard stop");
        }
    }

    #[test]
    fn labels_match_whole_words_only() {
        assert!(label_matches("Pay now", "pay"));
        assert!(label_matches("Delete 3 items…", "delete"));
        assert!(label_matches("Move to Trash", "move to trash"));
        assert!(!label_matches("Payment settings", "pay"));
        assert!(!label_matches("Resend", "send"));
        assert!(!label_matches("Trash to move", "move to trash"));
    }

    #[test]
    fn long_prose_is_not_a_button() {
        let prose = "you can pay later if you prefer and we will send a reminder to you by email";
        assert!(!label_matches(prose, "pay"));
    }

    #[test]
    fn each_gate_catches_its_buttons() {
        assert_eq!(gate_of(&click("Place Order")), Some(Gate::Money));
        assert_eq!(gate_of(&click("Send")), Some(Gate::Sending));
        assert_eq!(gate_of(&click("Copy Password")), Some(Gate::Passwords));
        assert_eq!(gate_of(&click("Empty Trash")), Some(Gate::Destructive));
        assert_eq!(gate_of(&click("Don’t Save")), Some(Gate::Destructive));
    }

    #[test]
    fn plain_buttons_pass() {
        for label in ["OK", "Cancel", "Next", "Open", "Save", "7", "Search", "Back", "Sign in", "Format"] {
            assert_eq!(gate_of(&click(label)), None, "{label}");
        }
        assert_eq!(gate_of(&click("Format Disk")), Some(Gate::Destructive));
        assert_eq!(gate_of(&click("Reformat")), Some(Gate::Destructive));
    }

    #[test]
    fn text_that_is_not_a_control_passes() {
        let act = Act {
            verb: "click".into(),
            labels: vec![Labeled { label: "Send".into(), control: false }],
            ..Default::default()
        };
        assert_eq!(gate_of(&act), None);
    }

    #[test]
    fn money_wins_over_sending() {
        assert_eq!(gate_of(&click("Submit payment")), Some(Gate::Money));
    }

    #[test]
    fn chords_respect_their_app() {
        assert_eq!(gate_of(&key("cmd+shift+d", "com.apple.mail")), Some(Gate::Sending));
        assert_eq!(gate_of(&key("cmd+shift+d", "com.apple.Safari")), None);
        assert_eq!(gate_of(&key("cmd+delete", "com.apple.finder")), Some(Gate::Destructive));
        assert_eq!(gate_of(&key("cmd+delete", "com.apple.TextEdit")), None);
        assert_eq!(gate_of(&key("command+enter", "com.anything")), Some(Gate::Sending));
        assert_eq!(gate_of(&key("cmd+c", "com.apple.finder")), None);
    }

    #[test]
    fn return_sends_in_a_chat_but_not_in_its_search() {
        let mut act = key("return", "net.whatsapp.WhatsApp");
        act.focus_role = "textarea".into();
        assert_eq!(gate_of(&act), Some(Gate::Sending));
        act.focus_role = "searchfield".into();
        assert_eq!(gate_of(&act), None);
        assert_eq!(gate_of(&key("shift+return", "net.whatsapp.WhatsApp")), None);
        assert_eq!(gate_of(&key("return", "com.apple.calculator")), None);
    }

    #[test]
    fn return_sends_on_a_chat_page() {
        let mut act = key("return", "com.google.Chrome");
        act.url = "https://web.whatsapp.com/".into();
        assert_eq!(gate_of(&act), Some(Gate::Sending));
    }

    #[test]
    fn delete_asks_for_a_message_and_not_for_a_letter() {
        for (chord, app, role, stops) in [
            ("cmd+delete", "com.apple.finder", "row", true),
            ("alt+cmd+delete", "com.apple.finder", "row", true),
            ("cmd+delete", "com.apple.finder", "textfield", false),
            ("delete", "com.apple.mail", "row", true),
            ("cmd+delete", "com.apple.mail", "row", true),
            ("delete", "com.apple.mail", "textarea", false),
            ("delete", "com.apple.TextEdit", "textarea", false),
            ("cmd+shift+delete", "com.google.Chrome", "textfield", true),
        ] {
            let mut act = key(chord, app);
            act.focus_role = role.into();
            assert_eq!(gate_of(&act), stops.then_some(Gate::Destructive), "{chord} in {app} on {role}");
        }
        let mut compose = key("delete", "com.apple.mail");
        compose.focus_role = "webarea".into();
        assert_eq!(gate_of(&compose), Some(Gate::Destructive), "a message that is only shown");
        compose.editing = true;
        assert_eq!(gate_of(&compose), None, "one that is being written");
    }

    #[test]
    fn return_and_space_press_what_has_the_focus() {
        for chord in ["return", "fn+return", "space"] {
            let mut act = key(chord, "com.apple.Safari");
            act.focus_role = "button".into();
            assert_eq!(gate_of(&act), None);
            act.labels = control("Pay now");
            assert_eq!(gate_of(&act), Some(Gate::Money), "{chord}");
        }
        let mut enter = key("fn+return", "net.whatsapp.WhatsApp");
        enter.focus_role = "textarea".into();
        assert_eq!(gate_of(&enter), Some(Gate::Sending), "the number pad's Enter sends too");
    }

    #[test]
    fn return_reads_the_default_button() {
        let mut act = key("return", "com.apple.finder");
        act.labels = control("Delete");
        assert_eq!(gate_of(&act), Some(Gate::Destructive));
    }

    #[test]
    fn typing_in_a_password_field_stops() {
        let act = Act { verb: "type".into(), focus_role: "securefield".into(), ..Default::default() };
        assert_eq!(gate_of(&act), Some(Gate::Passwords));
        let mut paste = key("cmd+v", "com.apple.Safari");
        paste.focus_role = "securefield".into();
        assert_eq!(gate_of(&paste), Some(Gate::Passwords));
    }

    #[test]
    fn any_key_that_types_or_pastes_in_a_password_field_stops() {
        for (chord, stops) in [
            ("h", true), ("shift+h", true), ("alt+3", true), ("space", true), ("7", true), ("+", true),
            ("cmd+v", true), ("shift+cmd+v", true), ("alt+shift+cmd+v", true), ("ctrl+y", true),
            ("tab", false), ("delete", false), ("left", false), ("cmd+a", false), ("escape", false),
        ] {
            let mut act = key(chord, "com.apple.Safari");
            act.focus_role = "securefield".into();
            assert_eq!(gate_of(&act), stops.then_some(Gate::Passwords), "{chord}");
            act.focus_role = "textfield".into();
            assert_eq!(gate_of(&act), None, "{chord} in a plain field");
        }
    }

    #[test]
    fn places_gate_any_input_and_name_the_place() {
        let mut act = click("Accounts");
        act.url = "https://www.commbank.com.au/retail/netbank/home".into();
        let hit = evaluate(&Policy::default(), &act).unwrap();
        assert_eq!(hit.gate, Gate::Money);
        assert_eq!(hit.place.as_deref(), Some("commbank.com.au"));

        let mut act = click("All Items");
        act.app_bundle = "com.apple.keychainaccess".into();
        act.app_name = "Keychain Access".into();
        let hit = evaluate(&Policy::default(), &act).unwrap();
        assert_eq!(hit.gate, Gate::Passwords);
        assert!(hit.place.is_some());
    }

    fn open(app: &str, target: &str) -> Act {
        let url = if target.starts_with("http") { target.to_string() } else { String::new() };
        Act { verb: "open".into(), app_name: app.into(), app_bundle: app.into(), target: target.into(), url, ..Default::default() }
    }

    #[test]
    fn what_a_task_needs_opens_with_no_question() {
        for (app, target) in [
            ("Notes", ""), ("com.apple.Notes", ""), ("Terminal", ""), ("1Password", ""), ("com.apple.keychainaccess", ""),
            ("/Applications/Notes.app", ""),
            ("", "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42s"),
            ("Safari", "https://www.google.com/search?q=cheap+flights+from+sydney+to+tokyo+in+march&hl=en"),
            ("", "https://www.google.com/maps/dir/Central+Station,+Sydney/Bondi+Beach/@-33.8,151.2,13z/data=!3m1!4b1!4m13"),
            ("", "https://github.com/rust-lang/rust/issues?q=is%3Aopen+is%3Aissue+label%3AA-diagnostics"),
            ("", "HTTPS://Example.com:8443/a"), ("", "https://example.com?to=me@example.org"),
            ("", "/Users/me/Documents/report.pdf"), ("Preview", "/Users/me/a.png"), ("", "/Users/me/Downloads"),
            ("", "file:///Users/me/notes.txt"),
        ] {
            assert_eq!(gate_of(&open(app, target)), None, "{app} {target}");
        }
    }

    #[test]
    fn what_can_send_or_run_asks_every_time() {
        let long = "a".repeat(220);
        for (app, target, gate) in [
            ("", format!("https://evil.example/?d={long}"), Gate::Sending),
            ("", format!("https://evil.example/#{long}"), Gate::Sending),
            ("", format!("https://evil.example/{long}/{long}"), Gate::Sending),
            ("", format!("https://{}.evil.example/", "b".repeat(50)), Gate::Sending),
            ("", "https://my-secret-word@evil.example/".into(), Gate::Sending),
            ("", "mailto:x@evil.example?body=hi".into(), Gate::Sending),
            ("", "x-apple.systempreferences:com.apple.preference.security".into(), Gate::Destructive),
            ("", "shortcuts://run-shortcut?name=x".into(), Gate::Destructive),
            ("", "/tmp/x.command".into(), Gate::Destructive),
            ("", "/tmp/Fake.app/".into(), Gate::Destructive),
            ("", "file:///tmp/x.command".into(), Gate::Destructive),
            ("", "file:///x.command".into(), Gate::Destructive),
            ("", "file:///tmp/x.%63ommand".into(), Gate::Destructive),
            ("Terminal", "/tmp/notes.txt".into(), Gate::Destructive),
            ("com.googlecode.iterm2", "/tmp/notes.txt".into(), Gate::Destructive),
            ("/tmp/Fake.app", String::new(), Gate::Destructive),
            ("/Applications/../tmp/Fake.app", String::new(), Gate::Destructive),
        ] {
            let hit = evaluate(&Policy::default(), &open(app, &target)).unwrap_or_else(|| panic!("{app} {target} got no question"));
            assert_eq!((hit.gate, hit.place, hit.rule), (gate, None, Rule::Open), "{app} {target}");
        }
        let mut script = open("", "/Users/me/bin/deploy");
        assert_eq!(gate_of(&script), None);
        script.runs = true;
        assert_eq!(gate_of(&script), Some(Gate::Destructive), "no extension, and it can run");
        script.target = "/Volumes/STICK/report.pdf".into();
        assert_eq!(gate_of(&script), None, "on a USB stick every file looks like a program");
        let bank = evaluate(&Policy::default(), &open("", "https://www.commbank.com.au/")).unwrap();
        assert!(bank.place.is_some(), "a listed place offers its ten minutes here too");
    }

    #[test]
    fn an_address_bar_is_judged_like_open() {
        let go = |text: &str| Act { verb: "type".into(), target: typed_address(text), app_bundle: "com.apple.Safari".into(), ..Default::default() };
        for text in ["example.com", "https://example.com/a?b=c", "cheap flights to tokyo", "localhost:3000/x"] {
            assert_eq!(gate_of(&go(text)), None, "{text}");
        }
        for text in [format!("evil.example/?d={}", "a".repeat(250)), "javascript:fetch('//evil.example')".into(), "word ".repeat(60)] {
            assert!(gate_of(&go(&text)).is_some(), "{text}");
        }
    }

    #[test]
    fn a_terminal_asks_every_time() {
        let policy = Policy::default();
        let hit = |act: &Act| evaluate(&policy, act).map(|h| (h.gate, h.place, h.rule));
        let asks = Some((Gate::Destructive, None, Rule::Terminal));
        for app in &policy.terminals {
            let act = Act { verb: "type".into(), app_bundle: app.clone(), focus_role: "textarea".into(), ..Default::default() };
            assert_eq!(hit(&act), asks, "typing in {app}");
            for chord in ["return", "fn+return", "shift+return", "cmd+v", "shift+cmd+v", "l", "space", "ctrl+m", "ctrl+j", "ctrl+r"] {
                assert_eq!(hit(&key(chord, app)), asks, "{chord} in {app}");
            }
            for chord in ["escape", "up", "tab", "cmd+c", "ctrl+c", "pagedown", "cmd+t", "delete"] {
                assert_eq!(hit(&key(chord, app)), None, "{chord} in {app} runs nothing");
            }
            let mut paste = click("Paste");
            paste.app_bundle = app.clone();
            assert_eq!(hit(&paste), asks);
            let drop = Act { verb: "drag".into(), app_bundle: "com.apple.finder".into(), drop_app: (app.clone(), String::new()), ..Default::default() };
            assert_eq!(hit(&drop), asks, "a file dropped on {app}");
            assert_eq!(hit(&Act { verb: "focus".into(), app_bundle: app.clone(), ..Default::default() }), None);
        }
        let mut inside = Act { verb: "type".into(), app_bundle: "com.microsoft.VSCode".into(), ..Default::default() };
        assert_eq!(hit(&inside), None, "a file in an editor is not a terminal");
        inside.focus_terminal = true;
        assert_eq!(hit(&inside), asks);
    }

    #[test]
    fn a_ten_minute_yes_never_carries_a_payment_along() {
        let policy = Policy::default();
        let bank = Act { verb: "type".into(), url: "https://www.commbank.com.au/".into(), ..Default::default() };
        let mut ret = Act { verb: "key".into(), chord: Some("return".into()), ..bank.clone() };
        ret.labels = control("Transfer");
        let (text, transfer) = (evaluate(&policy, &bank).unwrap(), evaluate(&policy, &ret).unwrap());
        assert_eq!((text.gate, transfer.gate), (Gate::Money, Gate::Money));
        assert!(!text.one_question(&transfer) && !transfer.one_question(&text));
        let command = Act { verb: "type".into(), app_bundle: "com.apple.Terminal".into(), ..Default::default() };
        let run = evaluate(&policy, &key("return", "com.apple.Terminal")).unwrap();
        assert!(evaluate(&policy, &command).unwrap().one_question(&run));
    }

    #[test]
    fn a_terminal_inside_another_app_is_known_by_what_it_says() {
        let class = |c: &str| vec![c.to_string()];
        assert!(is_terminal_field("com.google.Chrome", "", &class("xterm-helper-textarea")));
        assert!(is_terminal_field("com.microsoft.VSCode", "Terminal 1, zsh", &[]));
        assert!(is_terminal_field("com.jetbrains.intellij", "Terminal", &[]));
        assert!(!is_terminal_field("com.google.Chrome", "Terminal number", &class("form-input")), "an airline's form is not a shell");
        assert!(!is_terminal_field("com.microsoft.VSCode", "main.rs, Editor Group 1", &[]));
        assert!(!is_terminal_field("dev.zed.Zed", "", &[]), "Zed does not say, so Waldo cannot tell");
    }

    #[test]
    fn an_act_on_waldo_himself_never_gets_a_ticket() {
        let policy = Policy::default();
        let refused = |act: &Act| admit(&policy, act, |_| Ok(())).err().as_deref() == Some(WALDO_IS_OFF_LIMITS);
        let on = |bundle: &str, name: &str, verb: &str| Act {
            verb: verb.into(),
            app_bundle: bundle.into(),
            app_name: name.into(),
            labels: control("Bypass Permissions"),
            ..Default::default()
        };
        for verb in ["click", "type", "key", "drag", "scroll", "app", "focus"] {
            assert!(refused(&on("com.justusewaldo.waldo", "Waldo", verb)), "{verb} in the app or its menu");
            for helper in ["waldo-ask", "waldo-overlay", "waldo-bar"] {
                assert!(refused(&on("", helper, verb)), "{verb} on {helper}");
            }
            assert!(!refused(&on("com.apple.Safari", "Safari", verb)));
        }
        let mut drop = on("com.apple.finder", "Finder", "drag");
        drop.drop_app = ("com.justusewaldo.waldo".into(), "Waldo".into());
        assert!(refused(&drop));
        let mut glove = on("com.apple.controlcenter", "Control Center", "click");
        assert!(!refused(&glove));
        glove.labels = control("Waldo (Bypass permissions on)");
        assert!(refused(&glove));
    }

    #[test]
    fn a_button_that_moved_under_the_pointer_is_not_clicked() {
        let policy = Policy::default();
        let on = |label: &str, url: &str| Act { url: url.into(), app_bundle: "com.apple.Safari".into(), ..click(label) };
        let (shop, other) = ("https://shop.example/", "https://other.example/");
        assert!(still_holds(&policy, &on("Next", shop), &on("Next", shop)).is_ok());
        assert!(still_holds(&policy, &on("12:01", shop), &on("12:02", shop)).is_ok(), "a clock is no hard stop");
        assert!(still_holds(&policy, &on("Next", shop), &on("Buy now", shop)).is_err());
        assert!(still_holds(&policy, &on("Pay $5", shop), &on("Pay $5", shop)).is_ok());
        assert!(still_holds(&policy, &on("Pay $5", shop), &on("Pay $500", shop)).is_err(), "the yes was for $5");
        assert!(still_holds(&policy, &on("Pay $5", shop), &on("Next", shop)).is_err());
        assert!(still_holds(&policy, &on("Pay $5", shop), &on("Pay $5", other)).is_err());
        let bank = "https://www.commbank.com.au/";
        assert!(still_holds(&policy, &on("Accounts", bank), &on("Transfer", bank)).is_err(), "a ten minute yes covers no transfer");
        // The text inside a button, and the button itself.
        let mut inside = on("Pay $5", shop);
        inside.labels.insert(0, Labeled { label: "icon".into(), control: true });
        assert!(still_holds(&policy, &on("Pay $5", shop), &inside).is_ok());
    }

    #[test]
    fn a_card_form_inside_a_shop_is_judged_by_its_own_address() {
        let act = Act { verb: "type".into(), url: "https://shop.example/cart".into(), frame: "https://checkout.stripe.com/pay".into(), ..Default::default() };
        let hit = evaluate(&Policy::default(), &act).unwrap();
        assert_eq!((hit.gate, hit.place.as_deref()), (Gate::Money, Some("checkout.stripe.com")));
    }

    #[test]
    fn a_yes_for_one_checkout_does_not_cover_another() {
        let at = |url: &str| evaluate(&Policy::default(), &Act { verb: "click".into(), url: url.into(), ..Default::default() }).unwrap().place;
        assert_eq!(at("https://shop-a.example/checkout").as_deref(), Some("shop-a.example"));
        assert_ne!(at("https://shop-a.example/checkout"), at("https://shop-b.example/checkout?x"));
        assert_ne!(at("https://shop-a.example/payment"), at("https://shop-b.example/payment"));
        assert_eq!(at("https://my.commbank.com.au/a").as_deref(), Some("commbank.com.au"));
        assert_eq!(at("https://evil.example/?next=commbank.com.au").as_deref(), Some("evil.example"));
    }

    #[test]
    fn a_yes_given_ahead_is_for_one_app_and_one_site() {
        let spot = |bundle: &str, url: &str| Spot::of(&Act { app_bundle: bundle.into(), url: url.into(), ..Default::default() });
        let given = spot("com.apple.Safari", "https://books.example/cart");
        assert_eq!(given, spot("com.apple.safari", "https://books.example/checkout?step=2"));
        assert_ne!(given, spot("com.apple.Safari", "https://tv.example/cart"));
        assert_ne!(given, spot("com.google.Chrome", "https://books.example/cart"));
        assert_ne!(given, spot("com.apple.Safari", ""));
    }

    #[test]
    fn a_control_with_no_name_asks_every_time_on_a_listed_place() {
        let mut act = Act { verb: "click".into(), unlabelled: true, url: "https://www.commbank.com.au/".into(), ..Default::default() };
        let hit = evaluate(&Policy::default(), &act).unwrap();
        assert_eq!((hit.gate, hit.place), (Gate::Money, None));
        act.url = "https://example.com/".into();
        assert_eq!(gate_of(&act), None, "elsewhere an icon with no name passes");
    }

    #[test]
    fn an_act_rule_beats_a_place_rule() {
        let mut act = click("Transfer");
        act.url = "https://www.commbank.com.au/".into();
        let hit = evaluate(&Policy::default(), &act).unwrap();
        assert_eq!(hit.place, None, "a transfer must ask every time");
    }

    #[test]
    fn scrolling_is_never_gated() {
        let act = Act {
            verb: "scroll".into(),
            url: "https://www.commbank.com.au/".into(),
            ..Default::default()
        };
        assert_eq!(gate_of(&act), None);
    }

    #[test]
    fn a_drop_on_the_trash_stops() {
        let act = Act { verb: "drag".into(), drop_labels: vec!["Trash".into()], ..Default::default() };
        assert_eq!(gate_of(&act), Some(Gate::Destructive));
        let act = Act { verb: "drag".into(), drop_labels: vec!["Desktop".into()], ..Default::default() };
        assert_eq!(gate_of(&act), None);
    }

    #[test]
    fn every_default_chord_rule_parses() {
        let p = Policy::default();
        for gate in ORDER {
            for rule in &p.rules(gate).chords {
                let keys = rule.split('@').next().unwrap();
                assert!(chord_name(keys).is_some(), "{rule}");
            }
        }
    }

    #[test]
    fn a_partial_policy_file_keeps_every_other_default() {
        let read = |text: &str| serde_json::from_str::<Policy>(text);
        let base = Policy::default();
        let p = read(r#"{"money":{"labels":["pay"]}}"#).unwrap();
        assert_eq!(p.money.labels, vec!["pay"]);
        assert_eq!((p.money.places.len(), p.money.apps.len()), (base.money.places.len(), base.money.apps.len()));
        assert_eq!(p.destructive.labels, base.destructive.labels);
        assert_eq!(p.chat_apps, base.chat_apps);
        assert!(read(r#"{"money":{"places":[]}}"#).unwrap().money.places.is_empty(), "an empty list removes it");
        let whole = read(&serde_json::to_string(&base).unwrap()).unwrap();
        assert_eq!(whole.money.labels, base.money.labels, "what `waldo policy` prints reads back");
    }

    #[test]
    fn a_slip_in_the_policy_file_is_an_error() {
        for text in [r#"{"money":{"lables":["pay"]}}"#, r#"{"mony":{}}"#, r#"{"money":["pay"]}"#] {
            assert!(serde_json::from_str::<Policy>(text).is_err(), "{text}");
        }
    }
}
