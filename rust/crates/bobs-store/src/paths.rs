use std::env;
use std::path::{Path, PathBuf};

/// Where everything personal lives. None of it is in a project or in this program's source.
#[derive(Clone, Debug)]
pub struct Paths {
    pub config: PathBuf,
    pub data: PathBuf,
    pub run: PathBuf,
    /// The shared skills, unless the owner put them elsewhere.
    pub skills: PathBuf,
}

impl Paths {
    /// `BOBS_HOME` puts everything in one folder, which is how the tests stay apart from the real thing.
    pub fn from_env() -> Result<Self, String> {
        let var = |name| env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
        if let Some(home) = var("BOBS_HOME") {
            return Ok(Self::under(&home));
        }
        let home = var("HOME").ok_or("HOME isn't set")?;
        let data = var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")).join("bobs");
        // In the repo this was built from, or if that's gone, with the rest.
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3).filter(|p| p.join("rust").is_dir());
        let skills = repo.map_or(data.join("shared-skills"), |p| p.join("skills"));
        Ok(Paths {
            skills,
            config: var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")).join("bobs"),
            run: data.join("run"),
            data,
        })
    }

    pub fn under(home: &Path) -> Self {
        Paths { config: home.join("config"), data: home.join("data"), run: home.join("run"), skills: home.join("skills") }
    }

    pub fn cards(&self) -> PathBuf {
        self.config.join("cards.json")
    }

    pub fn projects(&self) -> PathBuf {
        self.config.join("projects.json")
    }

    /// What all agents are told about their owner.
    pub fn about_you(&self) -> PathBuf {
        self.config.join("about-you.md")
    }

    /// Whether the board starts with the guide.
    pub fn guided(&self) -> PathBuf {
        self.config.join("guided.json")
    }

    /// The guide needs a folder to be in. Nothing is kept there.
    pub fn guide(&self) -> PathBuf {
        self.data.join("guide")
    }

    /// The owner's OpenRouter key, in the form that `curl` reads. No card, project or agent in the sandbox can see it.
    pub fn openrouter_key(&self) -> PathBuf {
        self.config.join("openrouter-key")
    }

    pub fn socket(&self) -> PathBuf {
        self.run.join("daemon.sock")
    }

    pub fn lock(&self) -> PathBuf {
        self.run.join("daemon.lock")
    }

    pub fn project(&self, name: &str) -> PathBuf {
        self.data.join("projects").join(name)
    }

    /// What the daemon had to say.
    pub fn daemon_log(&self) -> PathBuf {
        self.data.join("daemon.log")
    }

    pub fn events(&self, project: &str) -> PathBuf {
        self.project(project).join("events.jsonl")
    }

    /// What a card remembers of a chat: its own one, or the one with everyone.
    pub fn conversation(&self, project: &str, card: &str, everyone: bool) -> PathBuf {
        self.project(project).join(if everyone { "conversations/everyone" } else { "conversations" }).join(format!("{card}.json"))
    }

    /// A project's jobs, and what the agents remember of their steps.
    pub fn jobs(&self, project: &str) -> PathBuf {
        self.project(project).join("jobs")
    }

    pub fn step(&self, project: &str, job: u64, step: &str, card: &str) -> PathBuf {
        self.jobs(project).join(job.to_string()).join(format!("{step}-{card}.json"))
    }

    /// Where agents put skills they make in a project, until we take them.
    pub fn new_skills(&self, project: &str) -> PathBuf {
        self.project(project).join("new-skills")
    }

    /// The same for its work on jobs.
    pub fn job_home(&self, project: &str, card: &str) -> PathBuf {
        self.project(project).join("homes/.jobs").join(card)
    }

    /// A card's private home folder inside the sandbox.
    pub fn sandbox_home(&self, project: &str, card: &str, everyone: bool) -> PathBuf {
        self.project(project).join(if everyone { "homes/everyone" } else { "homes" }).join(card)
    }
}
