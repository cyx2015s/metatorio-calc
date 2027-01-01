//! Activity files can be inspected and solved independently of any game editor.
//! The containing workspace supplies the cancellation namespace.
use crate::loaders::{DEFAULT_ID, Loaders};
use metatorio_tasks::Tasks;

pub struct ActivityHost {
    tasks: Tasks,
    loaders: Result<Loaders, String>,
}

impl ActivityHost {
    pub fn new(tasks: Tasks, loaders: Result<Loaders, String>) -> Self {
        Self { tasks, loaders }
    }

    pub fn activity_providers(&self) -> Result<&Loaders, String> {
        self.loaders.as_ref().map_err(Clone::clone)
    }

    pub fn activity_request(&self, id: &str) -> Result<Loaders, String> {
        match self.activity_providers() {
            Ok(loaders) => Ok(loaders.clone()),
            Err(_) if id == DEFAULT_ID => Ok(Loaders::portable()),
            Err(error) => Err(error),
        }
    }

    pub fn tasks(&self) -> &Tasks {
        &self.tasks
    }
}

/// A file is an immutable input, independent of the active Factorio project.
/// The preview and both solvers use the same compiler as the headless CLI.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(schemars::JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ActivityRequest {
    Preview,
    Full {
        solver: Option<metatorio_solver::LpSolver>,
        allow_approximate: bool,
    },
    ColumnGeneration {
        allow_approximate: bool,
    },
}

// A live command must name the approximation flag. Positional arrays and
// the legacy solver aliases accepted by saved projects are not commands.
mod activity_request_wire {
    use super::ActivityRequest;
    use serde::de::{Error, IgnoredAny, MapAccess, Visitor};

    crate::json_record! {
        struct Full {
            solver: Option<String>,
            allow_approximate: bool,
        }
    }
    crate::json_record! {
        struct Generated {
            allow_approximate: bool,
        }
    }

    struct Request;
    impl<'de> Visitor<'de> for Request {
        type Value = ActivityRequest;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("preview or one named full/column-generation request")
        }

        fn visit_str<E: Error>(self, value: &str) -> Result<Self::Value, E> {
            match value {
                "preview" => Ok(ActivityRequest::Preview),
                _ => Err(E::unknown_variant(value, &["preview"])),
            }
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let request = match map.next_key::<String>()?.as_deref() {
                Some("full") => {
                    let full = map.next_value::<Full>()?;
                    ActivityRequest::Full {
                        solver: full
                            .solver
                            .as_deref()
                            .map(str::parse)
                            .transpose()
                            .map_err(M::Error::custom)?,
                        allow_approximate: full.allow_approximate,
                    }
                }
                Some("column-generation") => ActivityRequest::ColumnGeneration {
                    allow_approximate: map.next_value::<Generated>()?.allow_approximate,
                },
                _ => return Err(M::Error::custom("需要 full 或 column-generation 求解请求")),
            };
            if map.next_key::<IgnoredAny>()?.is_some() {
                return Err(M::Error::custom("只允许一个求解请求"));
            }
            Ok(request)
        }
    }

    impl<'de> serde::Deserialize<'de> for ActivityRequest {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            d.deserialize_any(Request)
        }
    }
}

pub fn activity_loaders(
    state: &ActivityHost,
) -> Result<Vec<crate::loaders::LoaderDescriptor>, String> {
    Ok(state.activity_providers()?.descriptors())
}

pub async fn evaluate_activity_catalog(
    state: &ActivityHost,
    run_id: String,
    json: String,
    request: ActivityRequest,
    loader: String,
) -> Result<crate::Report, String> {
    evaluate_activity_catalog_at(state, run_id, json, request, loader, None).await
}

pub async fn evaluate_activity_catalog_at(
    state: &ActivityHost,
    run_id: String,
    json: String,
    request: ActivityRequest,
    loader: String,
    expected_revision: Option<String>,
) -> Result<crate::Report, String> {
    use crate::{Evaluation, Mode};
    let loaders = state.activity_request(&loader)?;
    run_read_task(state, &run_id, move || {
        let (mode, allow) = match request {
            ActivityRequest::Preview => (Mode::Preview, false),
            ActivityRequest::Full {
                solver,
                allow_approximate,
            } => (Mode::Full(solver.map(|s| s.as_str())), allow_approximate),
            ActivityRequest::ColumnGeneration { allow_approximate } => {
                (Mode::ColumnGeneration, allow_approximate)
            }
        };
        loaders.run(
            &loader,
            json,
            Evaluation::new(mode)
                .allow_approximate(allow)
                .export(true)
                .expect_revision(expected_revision.as_deref()),
        )
    })
    .await
}

/// Apply an entire batch against the caller's immutable native source.
/// No editor or process-local identity is stored in the project history.
pub async fn configure_activity(
    state: &ActivityHost,
    run_id: String,
    loader: String,
    json: String,
    changes: Vec<crate::editor::Change>,
) -> Result<crate::editor::Configuration, String> {
    let loaders = state.activity_request(&loader)?;
    run_read_task(state, &run_id, move || {
        loaders.configure(&loader, json, changes)
    })
    .await
}

pub async fn prepare_activity_file(
    state: &ActivityHost,
    run_id: String,
    loader: String,
    document: String,
    expected_revision: String,
    output: crate::project::ActivityFile,
) -> Result<String, String> {
    let loaders = state.activity_request(&loader)?;
    run_read_task(state, &run_id, move || {
        crate::project::prepare(
            &loaders,
            &loader,
            &document,
            Some(&expected_revision),
            output,
        )
    })
    .await
}

pub async fn inspect_activity_project(
    state: &ActivityHost,
    run_id: String,
    json: String,
) -> Result<crate::project::ActivityRecovery, String> {
    // Even a broken optional provider must not prevent read-only recovery.
    let loaders = state.activity_providers().ok().cloned();
    run_read_task(state, &run_id, move || {
        crate::project::read(&json, loaders.as_ref())
    })
    .await
}

async fn run_read_task<T: Send + 'static, E: std::fmt::Display + Send + 'static>(
    state: &ActivityHost,
    run_id: &str,
    task: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, String> {
    state.tasks.begin(run_id)?.compute(task).await
}
