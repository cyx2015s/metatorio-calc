use super::*;
use crate::ProjectImport;

impl RuntimeState {
    pub fn import_file(
        &mut self,
        file: ProjectImport,
        context: Option<&str>,
        store: Option<&PrototypeStore>,
    ) -> Result<(), RuntimeError> {
        let (document, notices) = file.resolve(context, store)?;
        self.append(document, notices)
    }
}

impl crate::state::read::ReadSnapshot {
    /// Export only the selected project from this pinned World.
    pub fn document_for_save(&self, project: ProjectId) -> Result<AppDocument, RuntimeError> {
        Ok(AppDocument::from_projects(vec![
            self.export_project(project)?,
        ]))
    }

    /// Encode all projects, including those with offline catalog references.
    pub fn encode_document(&self) -> Result<String, RuntimeError> {
        self.export_document().encode()
    }
}
