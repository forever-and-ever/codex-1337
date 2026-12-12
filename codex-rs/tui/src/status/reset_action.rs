use super::FieldFormatter;
use super::ReportRow;
use super::StatusReport;
use crate::status::StatusFieldId;

impl StatusReport {
    pub(crate) fn set_reset_action(&self, description: Option<String>) {
        self.rate_limit_state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reset_action = description;
    }

    pub(super) fn reset_row(formatter: &FieldFormatter, description: &str) -> ReportRow {
        let mut row = formatter.row("Redeem reset", vec![description.to_owned().into()]);
        if let Some(field) = &mut row.field {
            field.id = StatusFieldId::RedeemReset;
        }
        row
    }
}
