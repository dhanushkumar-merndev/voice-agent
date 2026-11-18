-- Each agent may pick its speech-to-text and AI model from the models the
-- platform admin turned on (NULL = the platform default).
ALTER TABLE agents
    ADD COLUMN stt_model TEXT CHECK (stt_model IS NULL OR length(stt_model) BETWEEN 1 AND 64),
    ADD COLUMN llm_model TEXT CHECK (llm_model IS NULL OR length(llm_model) BETWEEN 1 AND 64);
