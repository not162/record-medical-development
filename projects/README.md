# WHO Disease Outbreak News index

`who_disease_outbreak_news_2025_2026.csv` contains the 79 WHO Disease Outbreak News index records returned by the official public API for publication dates from 2025-01-01 onward, checked on 2026-11-30. The returned dates range from 2025-01-07 through 2026-11-24.

## Fields

- `report_date`: WHO report publication date (`YYYY-MM-DD`).
- `event_title`: report headline, retaining the event and location wording in the index.
- `report_url`: direct WHO article URL for the report.

## Scope and limitations

This is the set returned by the WHO index API for the requested publication-date filter, not an exhaustive record of all outbreaks worldwide. WHO states that Disease Outbreak News does not include every event it responds to. Publication does not provide a complete measure of disease prevalence or incidence. The CSV contains no patient records, case counts, outcomes, or clinical features, and must not be used as a clinical training/evaluation dataset or to make patient-care decisions.

The CSV is a point-in-time extract checked on 2026-11-30. Revisit the official page before use to verify current entries and report details: <https://www.who.int/emergencies/disease-outbreak-news>. The public data API is <https://www.who.int/api/emergencies/diseaseoutbreaknews>.

## Chatbot training source checked

The requested repository's `df_clinical_combined.csv` is available at <https://github.com/not162/machine-learning-Research/blob/main/df_clinical_combined.csv>. Its exact 66 rows already exist at `datasets/raw/df_clinical_combined.csv`; the upstream copy was verified against it. It has six department labels (11 examples each), no date column, and is a small triage classification set rather than a 2025-2026 disease-surveillance dataset. The SFT builder uses all 66 rows. If raw text triggers a PII check, it falls back to `text_clean`, removes the sensitive placeholders, and rechecks before generating a prompt; it never includes that row's raw identifiers.

The repository also has IndoBERT contextual embedding arrays with 768 features, within the requested 700-900 range, but they cover only 14 train, 5 validation, and 5 test rows. They do not map to the 66-row CSV, and the local IndoBERT directory contains tokenizer/config files but no model weights. Do not mix these arrays into the chatbot training data; regenerate embeddings from the eligible source rows with a complete encoder first. These contextual vectors can support classification/routing but do not train a response-generating chatbot by themselves.

The existing chatbot training path already separates Fast and Thinking SFT files and trains a LoRA language model per selected mode. A classifier (ML) and a response generator (DL) are different tasks; a valid 768-dimensional ML/DL comparison needs the regenerated, row-aligned embeddings and a defined label/task for each mode. No active Git hook is configured in this checkout; only Git's sample hooks are present.
