//! Modal and background-job variants of the Storage view, the project actions
//! and the scheduled jobs, kept out of app.rs's own enums.

use super::*;
use crate::config::MirrorConfig;
use crate::space::{Item, Report};

pub enum ExtraPick {
    /// Device whose disk the Storage view shows ("" = this device).
    SpaceDevice,
    /// Project actions menu (value: action id).
    Project,
    /// Device for a project action.
    ProjectDevice { action: String },
    /// Device for `devcmd dev`.
    Dev,
}

pub enum ExtraConfirm {
    SpaceDelete(Vec<Item>),
    RemoveSchedule(String),
    RemoveMirror(MirrorConfig),
}

pub enum ExtraJob {
    Space {
        device: Option<String>,
        result: Box<Result<Report, String>>,
    },
    SpaceFreed {
        freed: u64,
        errors: Vec<String>,
    },
}

impl App {
    pub(super) fn extra_pick(&mut self, action: ExtraPick, value: String) {
        match action {
            ExtraPick::SpaceDevice => self.space_device_chosen(value),
            ExtraPick::Project => self.project_action_chosen(&value),
            ExtraPick::ProjectDevice { action } => self.start_project_action(&action, &value),
            ExtraPick::Dev => self.start_dev(&value),
        }
    }

    pub(super) fn extra_confirm(&mut self, action: ExtraConfirm) {
        match action {
            ExtraConfirm::SpaceDelete(items) => self.free_space(items),
            ExtraConfirm::RemoveSchedule(name) => self.remove_schedule(&name),
            ExtraConfirm::RemoveMirror(m) => self.remove_mirror(&m),
        }
    }

    pub(super) fn extra_job(&mut self, job: ExtraJob) {
        match job {
            ExtraJob::Space { device, result } => self.on_space(device, *result),
            ExtraJob::SpaceFreed { freed, errors } => self.on_space_freed(freed, errors),
        }
    }
}
