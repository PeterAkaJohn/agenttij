//! Plugin configuration, as written in a layout or passed to `zellij plugin -c`.

use crate::color::Colors;
use std::collections::BTreeMap;

/// What the sidebar calls itself in its pane frame. Without this the frame shows
/// the plugin's url, which is a filesystem path and tells you nothing.
pub const DEFAULT_TITLE: &str = "agents";

/// Process names that mark a pane as an agent when nothing is reporting on it.
pub const DEFAULT_AGENTS: [&str; 5] = ["claude", "codex", "opencode", "aider", "gemini"];

/// Which agents a sidebar lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// Every agent on the machine. Picking one in another session means
    /// detaching from this one.
    #[default]
    All,
    /// Only agents in this session, for a workspace layout where picking an
    /// agent should never move you out of the session you are sitting in.
    Session,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Lowercased names matched against pane titles for discovery.
    pub agents: Vec<String>,
    pub scope: Scope,
    /// Pane frame title.
    pub title: String,
    /// Status glyph colours.
    pub colors: Colors,
    /// The `colors` string as written, to pass on to a peek instance.
    pub colors_raw: String,
    /// Command run when an agent becomes blocked on you, as words to exec. The
    /// agent's name is appended. Empty means no notification.
    pub notify: Vec<String>,
    /// The panes every new row starts with, one command line each: the first is
    /// the pane you see, the rest are parked behind it and reached with `v`. An
    /// entry with nothing in it is a plain shell. Empty means one plain shell,
    /// which is what a row was before this existed.
    pub group: Vec<String>,
    /// Set on a peek instance: the pane it mirrors, as `<session>:<pane>`. A
    /// sidebar with this set *is* the peek — it renders that pane and closes on
    /// any key, which a command pane cannot do because it cannot read one.
    pub peek: Option<(String, u32)>,
    /// Set on a help instance: this sidebar is the keybind list, and closes on
    /// any key.
    pub help: bool,
    /// Whether `R` may answer an agent that is waiting on you: the one thing
    /// besides `c` that types into an agent, so it is off unless a layout says.
    pub reply: bool,
    /// Machines to watch besides this one, by ssh host. Their agents appear in
    /// the list marked with the host they are on.
    pub hosts: Vec<String>,
    /// Set on a peek instance whose pane lives on another machine.
    pub peek_host: String,
    /// Set on a bar instance: one line of counts instead of a column of rows.
    pub bar: bool,
    /// Set on a controller: no column, no keys, nothing on screen. It manages
    /// this machine's rows on behalf of a sidebar somewhere else, which reaches
    /// it by pipe and reads what it publishes.
    pub remote: bool,
    /// Set on a jump instance: this one is the palette — everywhere you could
    /// go, filtered by typing.
    pub jump: bool,
    /// Set on the *other* palette: directories rather than destinations, for
    /// starting a row somewhere instead of going to one.
    pub dirs: bool,
    /// Name each pane in a row `<row> <n>/<total>`, so a pane says where it sits
    /// without the sidebar being on screen. On unless turned off.
    pub position: bool,
    /// Show only the selected agent's pane, parking the others out of sight
    /// instead of leaving them on screen.
    pub solo: bool,
    /// Name the session after the folder it was started in, once, if Zellij
    /// generated its name. `session_name "folder"` in a layout; nothing else is
    /// understood, because nothing else needs to be.
    pub folder_name: bool,
    /// Set on an overlay the sidebar opened as a popup, which Zellij draws with
    /// no frame: it draws its own, titled, around what it shows.
    pub popup: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            agents: DEFAULT_AGENTS.iter().map(|name| name.to_string()).collect(),
            scope: Scope::default(),
            title: DEFAULT_TITLE.to_string(),
            colors: Colors::default(),
            colors_raw: String::new(),
            notify: Vec::new(),
            group: Vec::new(),
            bar: false,
            remote: false,
            hosts: Vec::new(),
            peek_host: String::new(),
            peek: None,
            help: false,
            reply: false,
            jump: false,
            dirs: false,
            position: true,
            solo: false,
            folder_name: false,
            popup: false,
        }
    }
}

impl Config {
    /// Reads `agents` (a comma-separated list) and `scope`. Anything
    /// unparseable falls back to the default: a typo in a layout should not
    /// leave the sidebar unable to recognise anything.
    pub fn from_map(configuration: &BTreeMap<String, String>) -> Self {
        let agents: Vec<String> = configuration
            .get("agents")
            .map(|raw| {
                raw.split(',')
                    .map(|name| name.trim().to_lowercase())
                    .filter(|name| !name.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let scope = match configuration.get("scope").map(|raw| raw.trim()) {
            Some("session") => Scope::Session,
            _ => Scope::All,
        };

        let solo = configuration.get("solo").map(|raw| raw.trim()) == Some("true")
            || configuration.get("remote").map(|raw| raw.trim()) == Some("true");
        let help = configuration.get("help").map(|raw| raw.trim()) == Some("true");
        let reply = configuration.get("reply").map(|raw| raw.trim()) == Some("true");
        let dirs = configuration.get("dirs").map(|raw| raw.trim()) == Some("true");
        // A directory picker is a palette with a different list in it, so it
        // takes the same plumbing: one floating instance, typing, ranking.
        let jump = configuration.get("jump").map(|raw| raw.trim()) == Some("true") || dirs;
        let bar = configuration.get("bar").map(|raw| raw.trim()) == Some("true");
        let popup = configuration.get("popup").map(|raw| raw.trim()) == Some("true");
        // A controller is a sidebar with no screen, and solo is what it is for:
        // one pane of a row visible, the rest parked.
        let remote = configuration.get("remote").map(|raw| raw.trim()) == Some("true");
        let position = configuration.get("position").map(|raw| raw.trim()) != Some("false");
        // Not `name`: Zellij strips that key from a plugin's configuration
        // (`PluginUserConfiguration::new`) and it never arrives.
        let folder_name = configuration.get("session_name").map(|raw| raw.trim()) == Some("folder");

        // What each mode calls its pane when a layout does not say. Two panes
        // both called "agents" is only confusing in a pane list, since a bar is
        // borderless and shows no title at all — but confusing in a pane list is
        // where every one of these bugs starts.
        let default_title = if bar { "agenttij-bar" } else { DEFAULT_TITLE };
        // Not `title`: Zellij keeps that key for itself and it never reaches the
        // plugin — measured by dumping a launched plugin's configuration, which
        // showed every other key and not this one.
        let title = configuration
            .get("pane_title")
            .map(|raw| raw.trim())
            .filter(|raw| !raw.is_empty())
            .unwrap_or(default_title)
            .to_string();

        let notify: Vec<String> = configuration
            .get("notify")
            .map(|raw| raw.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default();

        // A pane per `;`, words split on whitespace — the same shape as
        // `notify`, and with the same limit: an argument with a space in it does
        // not survive, so anything that needs one belongs in a script whose path
        // goes here instead.
        let group: Vec<String> = configuration
            .get("group")
            .map(|raw| raw.trim())
            .filter(|raw| !raw.is_empty())
            .map(|raw| raw.split(';').map(|pane| pane.trim().to_owned()).collect())
            .unwrap_or_default();

        let hosts: Vec<String> = configuration
            .get("hosts")
            .map(|raw| {
                raw.split(',')
                    .map(|host| host.trim().to_owned())
                    .filter(|host| !host.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let peek_host = configuration
            .get("peek_host")
            .map(|raw| raw.trim().to_owned())
            .unwrap_or_default();

        let colors_raw = configuration.get("colors").cloned().unwrap_or_default();
        let colors = if colors_raw.is_empty() {
            Colors::default()
        } else {
            Colors::from_pairs(&colors_raw)
        };

        let peek = configuration.get("peek").and_then(|raw| {
            let (session, pane) = raw.trim().rsplit_once(':')?;
            Some((session.to_owned(), pane.trim().parse().ok()?))
        });

        let defaults = Self::default();
        Self {
            agents: if agents.is_empty() {
                defaults.agents
            } else {
                agents
            },
            scope,
            title,
            colors,
            colors_raw,
            notify,
            group,
            bar,
            remote,
            hosts,
            peek_host,
            peek,
            help,
            reply,
            jump,
            dirs,
            position,
            solo,
            folder_name,
            popup,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn defaults_cover_the_common_agents() {
        assert_eq!(Config::from_map(&map(&[])), Config::default());
        assert!(Config::default().agents.contains(&"claude".to_string()));
    }

    #[test]
    fn reads_and_normalises_a_list() {
        let config = Config::from_map(&map(&[("agents", "Claude, my-agent ,CODEX")]));
        assert_eq!(config.agents, vec!["claude", "my-agent", "codex"]);
    }

    #[test]
    fn scope_defaults_to_every_session() {
        assert_eq!(Config::from_map(&map(&[])).scope, Scope::All);
        assert_eq!(
            Config::from_map(&map(&[("scope", "nonsense")])).scope,
            Scope::All
        );
    }

    #[test]
    fn scope_can_be_narrowed_to_this_session() {
        assert_eq!(
            Config::from_map(&map(&[("scope", "session")])).scope,
            Scope::Session
        );
        assert_eq!(
            Config::from_map(&map(&[("scope", " session ")])).scope,
            Scope::Session
        );
    }

    #[test]
    fn the_pane_title_has_a_default_and_can_be_set() {
        assert_eq!(Config::from_map(&map(&[])).title, "agents");
        assert_eq!(
            Config::from_map(&map(&[("pane_title", "")])).title,
            "agents"
        );
        assert_eq!(
            Config::from_map(&map(&[("pane_title", " sessions ")])).title,
            "sessions"
        );
        // `title` is Zellij's own key and never arrives, so it must not be ours.
        assert_eq!(
            Config::from_map(&map(&[("title", "ignored")])).title,
            "agents"
        );
    }

    #[test]
    fn colours_default_and_can_be_overridden_per_status() {
        use crate::agent::Status;

        assert_eq!(Config::from_map(&map(&[])).colors, Colors::default());

        let config = Config::from_map(&map(&[("colors", "running=#ff8800")]));
        assert_eq!(config.colors.of(Status::Running), "38;2;255;136;0");
        assert_eq!(config.colors.of(Status::Done), "32", "default kept");
    }

    #[test]
    fn notifications_are_off_until_a_command_is_given() {
        assert!(Config::from_map(&map(&[])).notify.is_empty());
        assert!(Config::from_map(&map(&[("notify", "   ")]))
            .notify
            .is_empty());
        assert_eq!(
            Config::from_map(&map(&[("notify", "notify-send -u critical")])).notify,
            vec!["notify-send", "-u", "critical"]
        );
    }

    #[test]
    fn replying_to_an_agent_is_off_unless_a_layout_says() {
        assert!(!Config::from_map(&map(&[])).reply);
        assert!(!Config::from_map(&map(&[("reply", "yes")])).reply);
        assert!(Config::from_map(&map(&[("reply", "true")])).reply);
    }

    #[test]
    fn a_group_template_is_one_pane_per_semicolon() {
        assert!(Config::from_map(&map(&[])).group.is_empty());
        assert!(Config::from_map(&map(&[("group", "  ")])).group.is_empty());
        assert_eq!(
            Config::from_map(&map(&[("group", " claude ; nvim . ; ")])).group,
            vec!["claude", "nvim .", ""],
            "a trailing separator asks for a plain shell behind the rest"
        );
        // Separators on their own are three shells in a row, not a typo to
        // throw away — a row of plain panes is a thing people want.
        assert_eq!(
            Config::from_map(&map(&[("group", ";;")])).group,
            vec!["", "", ""]
        );
    }

    #[test]
    fn a_peek_target_is_a_session_and_a_pane() {
        assert_eq!(Config::from_map(&map(&[])).peek, None);
        assert_eq!(
            Config::from_map(&map(&[("peek", "main:7")])).peek,
            Some(("main".to_string(), 7))
        );
        // Session names may contain colons; the pane is the last field.
        assert_eq!(
            Config::from_map(&map(&[("peek", "od:d:12")])).peek,
            Some(("od:d".to_string(), 12))
        );
        assert_eq!(Config::from_map(&map(&[("peek", "main:x")])).peek, None);
        assert_eq!(Config::from_map(&map(&[("peek", "main")])).peek, None);
    }

    #[test]
    fn pane_positions_are_on_unless_turned_off() {
        assert!(Config::from_map(&map(&[])).position);
        assert!(Config::from_map(&map(&[("position", "true")])).position);
        assert!(!Config::from_map(&map(&[("position", "false")])).position);
    }

    #[test]
    fn a_controller_is_solo_without_being_told() {
        let control = Config::from_map(&map(&[("remote", "true")]));
        assert!(control.remote);
        assert!(control.solo, "one pane of a row visible is the whole job");
    }

    #[test]
    fn a_bar_names_its_own_pane() {
        assert_eq!(
            Config::from_map(&map(&[("bar", "true")])).title,
            "agenttij-bar"
        );
        assert_eq!(
            Config::from_map(&map(&[("bar", "true"), ("pane_title", "mine")])).title,
            "mine"
        );
    }

    #[test]
    fn the_jump_palette_is_a_mode_like_the_others() {
        assert!(!Config::from_map(&map(&[])).jump);
        assert!(Config::from_map(&map(&[("jump", "true")])).jump);
    }

    #[test]
    fn the_directory_picker_is_the_palette_with_another_list() {
        let picker = Config::from_map(&map(&[("dirs", "true")]));
        assert!(picker.dirs);
        assert!(picker.jump, "it is a palette, and takes the same plumbing");
        assert!(!Config::from_map(&map(&[("jump", "true")])).dirs);
    }

    #[test]
    fn hosts_are_a_list_and_default_to_this_machine_only() {
        assert!(Config::from_map(&map(&[])).hosts.is_empty());
        assert_eq!(
            Config::from_map(&map(&[("hosts", " dev1, build2 ,")])).hosts,
            vec!["dev1", "build2"]
        );
    }

    #[test]
    fn a_session_can_be_named_after_its_folder() {
        assert!(!Config::from_map(&map(&[])).folder_name);
        assert!(Config::from_map(&map(&[("session_name", "folder")])).folder_name);
        assert!(!Config::from_map(&map(&[("session_name", "true")])).folder_name);
        // `name` is Zellij's own and never reaches a plugin.
        assert!(!Config::from_map(&map(&[("name", "folder")])).folder_name);
    }

    #[test]
    fn solo_is_off_unless_asked_for() {
        assert!(!Config::from_map(&map(&[])).solo);
        assert!(!Config::from_map(&map(&[("solo", "yes")])).solo);
        assert!(Config::from_map(&map(&[("solo", "true")])).solo);
        assert!(Config::from_map(&map(&[("solo", " true ")])).solo);
    }

    #[test]
    fn scope_and_agents_are_read_independently() {
        let config = Config::from_map(&map(&[("agents", "claude"), ("scope", "session")]));
        assert_eq!(config.agents, vec!["claude"]);
        assert_eq!(config.scope, Scope::Session);
    }

    #[test]
    fn an_empty_or_junk_list_falls_back_to_defaults() {
        assert_eq!(Config::from_map(&map(&[("agents", "")])), Config::default());
        assert_eq!(
            Config::from_map(&map(&[("agents", " , ")])),
            Config::default()
        );
    }
}
