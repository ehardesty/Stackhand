use super::*;

/// One request to resolve a Project before the Supervisor starts.
#[derive(Clone, Debug)]
pub enum ResolutionRequest {
    /// Use exactly this Project path. No base-file discovery is performed.
    Explicit {
        path: PathBuf,
        profile: Option<String>,
    },
    /// Search for the nearest base file. `None` starts at the current
    /// directory; `Some` is useful for deterministic callers and tests.
    Discover {
        start_dir: Option<PathBuf>,
        profile: Option<String>,
    },
}

impl ResolutionRequest {
    pub fn explicit(path: impl Into<PathBuf>) -> Self {
        Self::Explicit {
            path: path.into(),
            profile: None,
        }
    }

    pub fn explicit_with_profile(path: impl Into<PathBuf>, profile: Option<String>) -> Self {
        Self::Explicit {
            path: path.into(),
            profile,
        }
    }

    pub fn discover_with_profile(profile: Option<String>) -> Self {
        Self::Discover {
            start_dir: None,
            profile,
        }
    }

    #[cfg(test)]
    pub fn discover_from(path: impl Into<PathBuf>) -> Self {
        Self::Discover {
            start_dir: Some(path.into()),
            profile: None,
        }
    }
}

/// The source information selected during one Project resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolutionSources {
    pub base: PathBuf,
    pub profile: Option<String>,
    pub local: Option<PathBuf>,
    pub explicit_override: bool,
}

/// One validated Project and the source summary that produced it.
#[derive(Debug)]
pub struct ProjectResolution {
    project: EffectiveProject,
    pub sources: ResolutionSources,
}

impl ProjectResolution {
    #[allow(dead_code)]
    pub fn project(&self) -> &EffectiveProject {
        &self.project
    }

    pub fn into_project(self) -> EffectiveProject {
        self.project
    }
}

/// Resolve and validate one Project before any Process starts.
pub fn resolve(request: ResolutionRequest) -> Result<ProjectResolution, ConfigError> {
    resolve_selected(request, None, None, None)
}

#[derive(Debug, Default)]
pub struct ProjectSelection {
    pub path: Option<PathBuf>,
    pub profile: Option<String>,
    pub override_path: Option<PathBuf>,
}

impl ProjectSelection {
    pub(crate) fn resolve(&self) -> Result<ProjectResolution, ConfigError> {
        resolve_selected(
            resolution_request(self.path.as_deref(), self.profile.as_deref()),
            self.override_path.as_deref(),
            None,
            None,
        )
    }

    pub(crate) fn resolve_interactive(
        &self,
    ) -> Result<(ProjectResolution, Inspection), ConfigError> {
        let mut capture = Inspection::default();
        let resolution = resolve_selected(
            resolution_request(self.path.as_deref(), self.profile.as_deref()),
            self.override_path.as_deref(),
            None,
            Some(&mut capture),
        )?;
        let sources = &resolution.sources;
        capture.paths = format!("Base · {}", sources.base.display());
        if let Some(path) = &sources.local {
            capture.paths.push_str(&format!(
                "\n{} · {}",
                if sources.explicit_override {
                    "Explicit override"
                } else {
                    "Local override"
                },
                path.display()
            ));
        }
        if (self.path.is_some() || self.override_path.is_some())
            && let Some(personal) = discover_local_override(&sources.base)
            && personal.canonicalize().ok()
                != sources.local.as_ref().and_then(|p| p.canonicalize().ok())
        {
            capture
                .paths
                .push_str("\nPersonal stackhand.local.yaml was skipped.");
        }
        Ok((resolution, capture))
    }
    pub fn explain(&self, name: &str) -> Result<(ResolutionSources, String), ConfigError> {
        let mut trace = explain::Trace::new(name);
        let resolution = resolve_selected(
            resolution_request(self.path.as_deref(), self.profile.as_deref()),
            self.override_path.as_deref(),
            Some(&mut trace),
            None,
        )?;
        let mut report = trace.finish()?;
        if (self.path.is_some() || self.override_path.is_some())
            && let Some(personal) = discover_local_override(&resolution.sources.base)
            && personal.canonicalize().ok()
                != resolution
                    .sources
                    .local
                    .as_ref()
                    .and_then(|path| path.canonicalize().ok())
        {
            report.push_str(
                "  Personal stackhand.local.yaml exists and was skipped by explicit selection.\n",
            );
        }
        Ok((resolution.sources, report))
    }

    pub fn validate(&self) -> Result<ResolutionSources, ConfigError> {
        self.resolve().map(|r| r.sources)
    }

    pub fn show(&self) -> Result<EffectiveProjectView, ConfigError> {
        self.resolve()?.view()
    }
}

fn resolve_selected(
    request: ResolutionRequest,
    selected: Option<&Path>,
    trace: Option<&mut explain::Trace>,
    inspection: Option<&mut Inspection>,
) -> Result<ProjectResolution, ConfigError> {
    let (base, profile, discover) = match request {
        ResolutionRequest::Explicit { path, profile } => (
            paths::absolute_normalized(&path)
                .with_context(|| format!("could not resolve Project path {}", path.display()))
                .map_err(config_error)?,
            profile,
            false,
        ),
        ResolutionRequest::Discover { start_dir, profile } => {
            let base = discover_base(start_dir.as_deref())?;
            (base, profile, true)
        }
    };
    let local = if let Some(file) = selected {
        let path = paths::absolute_normalized(file).map_err(config_error)?;
        if path == base
            || std::fs::canonicalize(&path)
                .ok()
                .is_some_and(|p| Some(p) == std::fs::canonicalize(&base).ok())
        {
            return Err(ConfigError {
                message: format!(
                    "--override cannot select the base Project '{}'",
                    base.display()
                ),
            });
        }
        Some(path)
    } else if discover {
        discover_local_override(&base)
    } else {
        None
    };
    let project = load_file_with_local(
        &base,
        profile.as_deref(),
        local.as_deref(),
        selected.is_some(),
        trace,
        inspection,
    )?;
    Ok(ProjectResolution {
        project,
        sources: ResolutionSources {
            base,
            profile,
            local,
            explicit_override: selected.is_some(),
        },
    })
}

/// Load and validate the Project at `path` through the shared resolver.
/// Relative working directories resolve from the configuration file's
/// directory.
#[allow(dead_code)]
pub fn load(path: &Path) -> Result<EffectiveProject, ConfigError> {
    resolve(ResolutionRequest::explicit(path)).map(ProjectResolution::into_project)
}

/// Resolve and validate a Project without starting the Supervisor. When no
/// path is provided, use the nearest discovered base file.
pub fn validate_project(explicit_path: Option<&Path>) -> Result<PathBuf, ConfigError> {
    validate_project_with_profile(explicit_path, None)
}

/// Resolve and validate a Project with one explicitly selected profile.
pub fn validate_project_with_profile(
    explicit_path: Option<&Path>,
    profile: Option<&str>,
) -> Result<PathBuf, ConfigError> {
    validate_project_sources(explicit_path, profile).map(|sources| sources.base)
}

/// Resolve and validate a Project, returning its selected sources.
pub fn validate_project_sources(
    explicit_path: Option<&Path>,
    profile: Option<&str>,
) -> Result<ResolutionSources, ConfigError> {
    resolve(resolution_request(explicit_path, profile)).map(|resolution| resolution.sources)
}

/// The source summary and redacted normalized YAML for one resolved Project.
#[derive(Debug)]
pub struct EffectiveProjectView {
    pub sources: ResolutionSources,
    pub yaml: String,
}

/// Resolve one Project and render the effective canonical configuration
/// without starting the Supervisor or any Process.
pub fn show_project(
    explicit_path: Option<&Path>,
    profile: Option<&str>,
) -> Result<EffectiveProjectView, ConfigError> {
    resolve(resolution_request(explicit_path, profile))?.view()
}

impl ProjectResolution {
    fn view(self) -> Result<EffectiveProjectView, ConfigError> {
        let yaml = show::render(&self.project)?;
        Ok(EffectiveProjectView {
            sources: self.sources,
            yaml,
        })
    }
}

fn resolution_request(explicit_path: Option<&Path>, profile: Option<&str>) -> ResolutionRequest {
    explicit_path.map_or_else(
        || ResolutionRequest::discover_with_profile(profile.map(str::to_owned)),
        |path| ResolutionRequest::explicit_with_profile(path, profile.map(str::to_owned)),
    )
}

fn discover_local_override(base: &Path) -> Option<PathBuf> {
    let candidate = base.parent()?.join(LOCAL_FILE_NAME);
    candidate.is_file().then_some(candidate)
}

pub(crate) fn discover_base(start_dir: Option<&Path>) -> Result<PathBuf, ConfigError> {
    let starting_path = match start_dir {
        Some(path) => paths::absolute_normalized(path),
        None => std::env::current_dir()
            .map(paths::normalize)
            .map_err(Into::into),
    }
    .with_context(|| "could not determine the Project discovery directory")
    .map_err(config_error)?;
    let mut directory = starting_path.clone();
    loop {
        let candidate = directory.join(BASE_FILE_NAME);
        if candidate.is_file() {
            return Ok(candidate);
        }
        if !directory.pop() {
            break;
        }
    }
    Err(config_error(anyhow::anyhow!(
        "could not find {BASE_FILE_NAME} from starting directory '{}'; checked that directory and each parent",
        starting_path.display()
    )))
}
