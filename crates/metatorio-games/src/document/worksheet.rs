//! A rendered worksheet is immutable for one native version and one provider.
//! Only the active view retains its controls. History does not pin choice lists.
use super::*;
use crate::{
    BindingIdentity,
    worksheet::{SheetProblem, SheetRequest, Worksheet, WorksheetEditor},
};
use std::sync::{Mutex, Weak};

#[derive(Default)]
pub(super) struct Displayed(Mutex<Option<(BindingIdentity, Weak<Worksheet>)>>);

impl Native {
    fn controls<D: Editable, C: WorksheetEditor<D>>(
        &self,
        selected: Binding<'_>,
    ) -> Result<Arc<Worksheet>, String> {
        let document = self.for_command::<D>(selected)?;
        let cached = || self.displayed.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((binding, weak)) = &*cached()
            && binding.matches(selected)
            && let Some(controls) = weak.upgrade()
        {
            return Ok(controls);
        }
        // Never call an extension while holding a lock.
        let controls = Arc::new(C::worksheet(document, selected.typed::<C>())?);
        *cached() = Some((selected.identity(), Arc::downgrade(&controls)));
        Ok(controls)
    }
}

#[derive(Clone, Copy)]
pub(super) struct SheetHandler {
    read: fn(&Native, Binding<'_>) -> Result<Arc<Worksheet>, String>,
    solve: fn(&Native, Binding<'_>, &str, bool) -> Result<Presentation, SheetProblem>,
}

impl Service {
    /// Use the same native draft, proposal and undo path as a form editor.
    pub fn worksheet<D: Editable, C: WorksheetEditor<D>>(
        label: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        let mut service = Self::editor::<D, C>(label, description);
        let handler = service.operation.as_mut().expect("registered editor");
        handler.schema = schema::<SheetRequest>;
        handler.worksheet = Some(SheetHandler {
            read: Native::controls::<D, C>,
            solve: |native, selected, input, view| {
                let document = native.for_command::<D>(selected)?;
                let answer = C::solve(document, selected.typed::<C>(), arguments(input)?)?;
                Ok(answer.encode(view)?)
            },
        });
        handler.write = Some(editing::Write::Edit(|native, selected, input| {
            let changes: Vec<_> = arguments(input)?;
            native.controls::<D, C>(selected)?.check_edits(&changes)?;
            let doc = native.for_command::<D>(selected)?;
            let next = doc.propose(|draft| C::edit(doc, draft, selected.typed::<C>(), changes))?;
            Ok(next.map(Native::new))
        }));
        service
    }
}

impl SheetHandler {
    pub(super) fn run(
        self,
        session: &Session,
        selected: Binding<'_>,
        input: &str,
        view: bool,
    ) -> Result<Reply, SheetProblem> {
        let request: SheetRequest = arguments(input)?;
        let controls = (self.read)(&session.document, selected)?;
        if let Some(id) = request.preset {
            let preset = controls
                .presets
                .iter()
                .find(|p| p.id == id)
                .ok_or_else(|| format!("当前工作表没有求解预设 {id}"))?;
            let answer = (self.solve)(&session.document, selected, &preset.input, view).map_err(
                |mut problem| {
                    problem.hints.retain(|h| controls.offers(h));
                    problem
                },
            )?;
            return Ok(session.reply(Some(selected), answer));
        }
        if view {
            let mut reply = session.reply(Some(selected), (Value::Null, None));
            reply.worksheet = Some(controls);
            return Ok(reply);
        }
        let value = serde_json::to_value(&controls).map_err(|e| e.to_string())?;
        Ok(session.reply(Some(selected), (value, None)))
    }
}
