//! Read evidence, not verdicts. The same speech is visible during an interruption
//! and hidden after a final answer. Only the reader knows the whole right context.
//! The virtual key lives in `0013_dialogue.sql`; older writers maintain it too.
pub(super) const CANDIDATES: &str = "
 AND dialogue_key IS NOT NULL
 AND (item_type != 'thought' OR EXISTS (
    SELECT 1 FROM thread_items AS bill
    WHERE bill.thread_id = thread_items.thread_id
      AND bill.item_type = 'stepAdmission' AND bill.dialogue_key IS NOT NULL
      AND bill.dialogue_key = thread_items.dialogue_key
 ))";
