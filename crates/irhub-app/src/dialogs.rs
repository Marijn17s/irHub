//! Generic dialogs

use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle;

use crate::app::App;
use crate::{Confirm, Prompt};

type Action = Box<dyn FnOnce(&Rc<App>)>;
type Validator = Box<dyn Fn(&str) -> Result<(), String>>;
type Submit = Box<dyn FnOnce(&Rc<App>, String)>;

pub struct ConfirmSpec {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    /// Empty for no middle button
    pub secondary_label: String,
    pub danger: bool,
}

pub struct PromptSpec {
    pub title: String,
    pub description: String,
    pub label: String,
    pub value: String,
    pub confirm_label: String,
}

#[derive(Default)]
pub struct Dialogs {
    confirm: RefCell<Option<(Action, Option<Action>)>>,
    prompt: RefCell<Option<(Validator, Submit)>>,
}

impl Dialogs {
    pub fn confirm(
        &self,
        app: &Rc<App>,
        spec: ConfirmSpec,
        on_confirm: impl FnOnce(&Rc<App>) + 'static,
        on_secondary: Option<Action>,
    ) {
        *self.confirm.borrow_mut() = Some((Box::new(on_confirm), on_secondary));
        let g = app.window.global::<Confirm>();
        g.set_title(spec.title.into());
        g.set_message(spec.message.into());
        g.set_confirm_label(spec.confirm_label.into());
        g.set_secondary_label(spec.secondary_label.into());
        g.set_danger(spec.danger);
        g.set_open(true);
    }

    pub fn prompt(
        &self,
        app: &Rc<App>,
        spec: PromptSpec,
        validate: impl Fn(&str) -> Result<(), String> + 'static,
        on_submit: impl FnOnce(&Rc<App>, String) + 'static,
    ) {
        let g = app.window.global::<Prompt>();
        g.set_title(spec.title.into());
        g.set_description(spec.description.into());
        g.set_label(spec.label.into());
        g.set_value(spec.value.as_str().into());
        g.set_confirm_label(spec.confirm_label.into());
        g.set_error("".into());
        *self.prompt.borrow_mut() = Some((Box::new(validate), Box::new(on_submit)));
        g.set_open(true);
    }
}

pub fn wire(app: &Rc<App>) {
    let confirm = app.window.global::<Confirm>();
    let close_confirm = |app: &Rc<App>| -> Option<(Action, Option<Action>)> {
        app.window.global::<Confirm>().set_open(false);
        app.dialogs.confirm.borrow_mut().take()
    };
    confirm.on_confirm(cb!(app, |app| if let Some((action, _)) = close_confirm(&app) {
        action(&app)
    }));
    confirm.on_secondary(cb!(
        app,
        |app| if let Some((_, Some(action))) = close_confirm(&app) {
            action(&app)
        }
    ));
    confirm.on_cancel(cb!(app, |app| {
        close_confirm(&app);
    }));

    let prompt = app.window.global::<Prompt>();
    prompt.on_changed(cb!(app, |app, value: slint::SharedString| {
        let error = match app.dialogs.prompt.borrow().as_ref() {
            Some((validate, _)) if !value.trim().is_empty() => validate(&value).err().unwrap_or_default(),
            _ => String::new(),
        };
        app.window.global::<Prompt>().set_error(error.into());
    }));
    prompt.on_confirm(cb!(app, |app| {
        let g = app.window.global::<Prompt>();
        let value = g.get_value().trim().to_owned();
        let verdict = app
            .dialogs
            .prompt
            .borrow()
            .as_ref()
            .map(|(validate, _)| validate(&value));
        match verdict {
            Some(Ok(())) => {
                g.set_open(false);
                let pending = app.dialogs.prompt.borrow_mut().take();
                if let Some((_, submit)) = pending {
                    submit(&app, value);
                }
            }
            Some(Err(e)) => g.set_error(e.into()),
            None => g.set_open(false),
        }
    }));
    prompt.on_cancel(cb!(app, |app| {
        app.window.global::<Prompt>().set_open(false);
        app.dialogs.prompt.borrow_mut().take();
    }));
}
