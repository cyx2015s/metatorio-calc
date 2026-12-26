use std::{path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Emitter, Manager};

/// 暂存系统文件打开请求，直到前端完成启动并订阅事件。
#[derive(Default)]
pub struct OpenRequests(Mutex<Vec<PathBuf>>);

impl OpenRequests {
    pub fn push(&self, files: impl IntoIterator<Item = PathBuf>) {
        if let Ok(mut pending) = self.0.lock() {
            for file in files {
                if !pending.contains(&file) {
                    pending.push(file);
                }
            }
        }
    }
    pub fn take(&self) -> Result<Vec<String>, String> {
        let paths = std::mem::take(&mut *self.0.lock().map_err(|error| error.to_string())?);
        paths
            .iter()
            .map(|path| metatorio_shell::app::project_path_text(path).map(str::to_owned))
            .collect::<Result<_, _>>()
            .map_err(|e| format!("未打开本批工程文件。{e}"))
    }
}

pub fn request(app: &AppHandle, files: impl IntoIterator<Item = PathBuf>) {
    app.state::<OpenRequests>().push(files);
    let _ = app.emit("project-open-requested", ());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_requests_survive_before_subscription_and_drain_once() {
        let requests = OpenRequests::default();
        requests.push([
            PathBuf::from("中文 空格.metatorio"),
            PathBuf::from("two.json"),
        ]);
        requests.push([PathBuf::from("中文 空格.metatorio")]);
        assert_eq!(
            requests.take().unwrap(),
            ["中文 空格.metatorio", "two.json"]
        );
        assert!(requests.take().unwrap().is_empty());
        requests.push([PathBuf::from("later.metatorio")]);
        assert_eq!(requests.take().unwrap(), ["later.metatorio"]);
    }
}
