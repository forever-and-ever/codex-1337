-- A sparse spine over the existing physical order. No duplicate message text.
-- Empty string: unconditional evidence. Response ID: join a thought to a
-- possible reply or admission. NULL: work. Older writers maintain both indexes.
ALTER TABLE thread_items ADD COLUMN dialogue_key TEXT GENERATED ALWAYS AS (
    CASE
        -- Be conservative for old writers without a discriminator.
        WHEN item_type IN ('', 'userMessage', 'agentMessage', 'enteredReviewMode', 'exitedReviewMode') THEN ''
        WHEN item_type IN ('toolInput', 'functionCallOutput', 'stepAdmission', 'thought') THEN CASE
            -- Leave unreadable rows to the ordinary item decoder.
            WHEN NOT json_valid(item_json) THEN ''
            WHEN item_type = 'toolInput' AND json_extract(item_json, '$.name.name') = 'request_user_input' THEN ''
            WHEN item_type = 'functionCallOutput' AND json_extract(item_json, '$.name') = 'request_user_input' THEN ''
            WHEN item_type = 'thought' THEN json_extract(item_json, '$.responseId')
            -- A step without a reply can still admit a user's steer.
            WHEN item_type = 'stepAdmission' AND (
                json_array_length(item_json, '$.messageIds') > 0
                OR json_array_length(item_json, '$.admission.arrivals') > 0
            ) THEN json_extract(item_json, '$.responseId')
        END
    END
) VIRTUAL;

CREATE INDEX idx_thread_items_dialogue ON thread_items(thread_id, rollout_ordinal, item_type, dialogue_key)
    WHERE dialogue_key IS NOT NULL;
CREATE INDEX idx_thread_items_reply_steps ON thread_items(thread_id, dialogue_key)
    WHERE item_type = 'stepAdmission' AND dialogue_key IS NOT NULL;
