/** Shapes returned by the voice backend's /v1 API. */

export type CallStatus = "queued" | "ringing" | "in_progress" | "completed" | "failed" | "no_answer" | "busy";

export interface CallSummary {
  call_id: string;
  status: CallStatus;
  to: string;
  lead_name: string;
  agent_id: string | null;
  agent_name: string | null;
  language: string;
  detected_language: string | null;
  created_at: string;
  answered_at: string | null;
  ended_at: string | null;
  duration_secs: number | null;
  end_reason: string | null;
  in_progress: boolean;
  interest_level: string | null;
  summary: string | null;
  appointments: number;
  voice_to_voice_p50_ms: number | null;
  review_score: number | null;
  rating: Rating | null;
  /** How the caller behaved, 1-5 stars (1-2: abusive language, flagged). */
  caller_rating: number | null;
  caller_rating_reason: string | null;
  /** What the organisation was charged, GST included; null until priced. */
  charge: number | null;
  charge_pending: boolean;
  direction: CallDirection;
  handled_by: HandledBy;
  /** The last menu option the caller pressed (inbound). */
  ivr_label: string | null;
  /** The staff member who talked to the customer. */
  staff_name: string | null;
  /** Real cost: platform admin only. */
  cost_excl_gst?: number;
  cost_incl_gst?: number;
  telephony_pending?: boolean;
}

export type CallDirection = "outbound" | "inbound";
export type HandledBy = "ai" | "staff" | "ivr";

/** One step through the IVR: a key pressed (or none) in a menu. */
export interface IvrStep {
  menu: string;
  digit: string | null;
  label: string | null;
  at_ms: number;
}

export interface CallList {
  total: number;
  limit: number;
  offset: number;
  calls: CallSummary[];
}

export interface Percentiles {
  p50: number | null;
  p95: number | null;
  n?: number;
}

export interface TurnLatency {
  turn_seq: number;
  speech_end_ms: number | null;
  stt_final_ms: number | null;
  llm_first_token_ms: number | null;
  tts_first_byte_ms: number | null;
  first_audio_sent_ms: number | null;
  spoken_chars: number;
  cap_triggered: boolean;
  llm_model: string | null;
  llm_attempts: number;
}

export interface CallDetail {
  call_id: string;
  status: CallStatus;
  to: string;
  lead_name: string;
  agent_id: string | null;
  agent_name: string | null;
  collect_fields: LeadField[];
  knowledge_base_id: string | null;
  language: string;
  detected_language: string | null;
  voice: string | null;
  created_at: string;
  started_at: string | null;
  answered_at: string | null;
  ended_at: string | null;
  duration_secs: number | null;
  end_reason: string | null;
  /** The phone provider's own words when the call could not be placed (platform admin only). */
  error_detail?: string | null;
  /** How audio flowed through the relay on a staff call. */
  relay_stats?: RelayStats | null;
  direction: CallDirection;
  /** The organisation's number: caller ID out, number dialled in. */
  business_number: string | null;
  handled_by: HandledBy;
  ivr_menu_id: string | null;
  ivr_path: IvrStep[] | null;
  /** Seconds in menus before the agent (or staff) took the call. */
  ivr_secs: number | null;
  staff_id: string | null;
  staff_name: string | null;
  /** When the customer and the staff member were connected. */
  connected_at: string | null;
  in_progress: boolean;
  transcript: {
    seq: number;
    role: "user" | "assistant" | "tool" | "staff";
    text: string;
    language: string | null;
    interrupted: boolean;
    live_text: string | null;
    at: string;
  }[];
  extracted_fields: ExtractedFields | null;
  follow_ups: { topic: string; at: string }[];
  appointments: { starts_at: string; duration_mins: number; name: string; status: string }[];
  recording_url: string | null;
  review: CallReview | null;
  /** Lessons the reviewer suggested from this call. */
  lessons: Lesson[];
  rating: Rating | null;
  rating_note: string | null;
  /** How the caller behaved, 1-5 stars (1-2: abusive language, flagged). */
  caller_rating: number | null;
  caller_rating_reason: string | null;
  caller_flagged: boolean;
  latency: {
    turns: number;
    voice_to_voice_ms: Percentiles;
    stt_final_ms: Percentiles;
    llm_first_token_ms: Percentiles;
    tts_first_byte_ms: Percentiles;
    per_turn: TurnLatency[];
  };
  charge: CallCharge;
  /** Platform admin only. */
  usage?: {
    stt_seconds: number;
    tts_chars: number;
    llm: Record<string, { prompt_tokens?: number; cached_prompt_tokens?: number; completion_tokens?: number }>;
  };
  /** What the call really cost: platform admin only. */
  cost?: {
    ai: {
      stt: number;
      tts: number;
      llm: number;
      /** Part of `llm`: replies cut short whose usage was estimated. */
      llm_estimated: number;
      /** Greeting audio synthesized for this call. */
      tts_greeting: number;
      extraction: number;
      review: number;
      stt_retranscribe: number;
      stt_staff: number;
      stt_voicemail: number;
      tts_ivr: number;
      total: number;
      tts_cached_chars: number;
    };
    telephony: {
      call: number | null;
      billed_secs: number | null;
      rate_per_min: number | null;
      pending: boolean;
      unused_paid_secs: number | null;
    };
    per_minute_excl_gst: number | null;
    total_excl_gst: number;
    gst_percent: number;
    total_incl_gst: number;
  };
}

export type ChargeKind = "ai" | "staff" | "ivr";

export interface ChargeLine {
  kind: ChargeKind;
  label: string;
  secs: number;
  billed_secs: number;
  /** Platform fee, ₹ per minute. */
  rate_per_min: number;
  /** Real cost share (phone + AI), ₹ before GST. Missing on calls charged before cost-plus billing. */
  cost?: number;
  /** Platform fee, ₹ before GST. */
  fee?: number;
  /** Cost + fee, ₹ before GST. */
  amount: number;
}

/** What the organisation pays for a call. */
export interface CallCharge {
  /** GST included; null while the call is live or not yet priced. */
  total: number | null;
  pending: boolean;
  lines: ChargeLine[];
  pulse_secs?: number;
  /** Real cost (phone + AI) included, before GST. Missing on calls charged before cost-plus billing. */
  cost?: number;
  /** Platform fees included, before GST. */
  fee?: number;
  subtotal?: number;
  gst_percent?: number;
  gst?: number;
  /** Placed before billing started: not charged. */
  before_billing?: boolean;
}

/** A person's verdict on a call: 1 good, -1 bad. */
export type Rating = 1 | -1;

export interface CallReview {
  /** 1-10. */
  score: number;
  went_well: string[];
  mistakes: { turn: number | null; kind: string; what: string }[];
  model?: string;
  reviewed_at?: string;
  with_feedback?: boolean;
}

export interface Lesson {
  id: string;
  agent_id: string;
  call_id: string | null;
  /** The instruction the agent will follow. */
  lesson: string;
  /** What went wrong on the call. */
  mistake: string;
  source: "review" | "feedback";
  status: "suggested" | "applied" | "rejected";
  created_at: string;
  decided_at: string | null;
}

export interface Training {
  /** The agent's train.md, added to its prompt on every call. */
  training_notes: string;
  auto_apply_lessons: boolean;
  max_chars: number;
  /** Lessons shared by every agent (prompts/train.md on the server). */
  shared_notes: string;
}

export interface ExtractedFields {
  name: string | null;
  interest_level: "high" | "medium" | "low" | "none" | null;
  budget: string | null;
  preferred_language: string | null;
  follow_up_date: string | null;
  objections: string[];
  summary: string;
  custom?: Record<string, string | number | boolean | null>;
}

export interface Keyed {
  key: string;
  calls: number;
}

export interface Stats {
  from: string;
  to: string;
  days: number;
  gst_percent: number;
  totals: {
    calls: number;
    answered: number;
    answer_rate: number | null;
    talk_minutes: number;
    avg_call_secs: number | null;
    appointments_booked: number;
    active_calls: number;
    stt_seconds?: number;
    tts_chars?: number;
    reviewed_calls: number;
    avg_review_score: number | null;
  };
  /** What the organisation was charged, GST included. */
  charges: { total: number; per_answered_call: number | null; per_talk_minute: number | null };
  /** Real cost: platform admin only. */
  cost?: {
    ai: {
      stt: number;
      tts: number;
      llm: number;
      extraction: number;
      review: number;
      stt_retranscribe: number;
      tts_greeting: number;
      tts_ivr?: number;
      stt_voicemail?: number;
      stt_staff?: number;
      other?: number;
      total: number;
    };
    /** Spend that belongs to no single call. */
    other: { tts_cache: number; prompt_edit: number; kb_optimise: number; total: number };
    telephony: number;
    telephony_pending_calls: number;
    number_rental_per_month: number;
    total_excl_gst: number;
    total_incl_gst: number;
    per_talk_minute_excl_gst: number | null;
    per_answered_call_excl_gst: number | null;
    per_answered_call_incl_gst: number | null;
  };
  latency_ms: {
    turns: number;
    voice_to_voice: Percentiles;
    stt_final: Percentiles;
    llm_first_token: Percentiles;
    tts_first_byte: Percentiles;
  };
  daily: {
    date: string;
    calls: number;
    answered: number;
    talk_minutes: number;
    charged: number;
    ai_cost?: number;
    telephony_cost?: number;
    cost_incl_gst?: number;
  }[];
  by_agent: {
    agent_id: string | null;
    name: string;
    calls: number;
    answered: number;
    talk_minutes: number;
    charged: number;
    cost_excl_gst?: number;
    cost_incl_gst?: number;
    appointments: number;
    avg_review_score: number | null;
  }[];
  by_status: Keyed[];
  by_language: Keyed[];
  by_end_reason: Keyed[];
  by_interest: Keyed[];
}

export type FieldKind = "text" | "number" | "date" | "boolean" | "choice";

export interface LeadField {
  key: string;
  label: string;
  description: string;
  type: FieldKind;
  options?: string[];
  required: boolean;
}

export interface Agent {
  id: string;
  name: string;
  description: string;
  prompt: string;
  greeting: string | null;
  knowledge_base_id: string | null;
  language: string;
  voice: string | null;
  /** TTS model of `voice`; null = each language's own voice. */
  tts_model: string | null;
  booking: boolean;
  max_duration_secs: number | null;
  fields: LeadField[];
  created_at: string;
  updated_at: string;
  calls?: number;
  last_call_at?: string | null;
  avg_review_score?: number | null;
  /** Lessons waiting for approval. */
  suggested_lessons?: number;
  /** What its calls were charged, GST included (list only). */
  calls_charged_inr?: number;
  /** What its calls cost the platform (platform owner only, list only). */
  calls_cost_inr?: number;
  /** "Edit with AI" runs on its prompt, and their cost (cost: platform owner only). */
  ai_edits?: number;
  ai_edit_cost_inr?: number;
}

export interface KnowledgeBase {
  id: string;
  name: string;
  created_at: string;
  documents: number;
  ready_documents: number;
  chunks: number;
  size_bytes: number;
  /** AI cost of all its website imports (₹, before GST). */
  ai_cost_inr: number;
}

export interface KbDocument {
  id: string;
  filename: string;
  status: "pending" | "processing" | "ready" | "failed";
  error: string | null;
  size_bytes: number | null;
  chunks: number;
  created_at: string;
  /** The web page it was imported from (website imports). */
  source_url: string | null;
}

export interface KbCrawl {
  id: string;
  url: string;
  max_pages: number;
  status: "crawling" | "optimising" | "saving" | "done" | "failed";
  pages_found: number;
  pages_saved: number;
  pages_skipped: number;
  skipped: { url: string; reason: string }[];
  error: string | null;
  created_at: string;
  finished_at: string | null;
  /** Pages the AI rewrote into clean notes. */
  pages_optimised: number;
  /** What the AI cost (₹, before GST). */
  ai_cost_inr: number;
  /** Pages kept as read, and why. */
  ai_notes: { url: string; reason: string }[];
  /** What the AI did with each page, and its cost. */
  ai_pages: { name: string; url: string; result: "optimised" | "kept" | "overview" | "no_overview"; reason: string | null; cost_inr: number }[];
  /** Key details (business name, address, hours…) the site does not state; null when not checked. */
  missing: string[] | null;
}

/** "Optimise with AI" on one uploaded document. */
export interface KbDocumentRun {
  name: string;
  result: "optimised" | "kept";
  reason: string | null;
  cost_inr: number;
  created_at: string;
}

/** Key details the latest import found missing, and the answers typed for them. */
export interface KbDetails {
  checklist: string[];
  missing: string[] | null;
  details: Record<string, string>;
}

export interface KbDocumentDetail extends Omit<KbDocument, "chunks"> {
  content_type: string | null;
  /** The uploaded text, for Markdown and plain-text files up to 1 MB. */
  text: string | null;
  /** Signed link to the uploaded file; lasts `file_url_expires_in_secs`. */
  file_url: string | null;
  file_url_expires_in_secs: number;
  chunks: { seq: number; content: string; tokens: number }[];
}

export interface SearchHit {
  content: string;
  score: number;
  document_id?: string;
  filename?: string;
  seq?: number;
}

export interface TtsVoice {
  id: string;
  name: string;
  /** Speaking style ("conversation"); empty for voices that speak every language. */
  style: string;
  languages: string[];
}

export interface TtsModel {
  model: string;
  label: string;
  about: string;
  /** Every voice speaks every language of the model. */
  multilingual: boolean;
  languages: string[];
  inr_per_1k_chars: number;
  voices: TtsVoice[];
  /** Voices Sarvam no longer lists (still usable by agents that have them). */
  retired: string[];
}

export interface Options {
  personas: { name: string; description: string; prompt: string }[];
  languages: { code: string; speaker: string; model: string; agent_name: string | null }[];
  fallback_language: string;
  llm_models: string[];
  default_llm_model: string;
  tts_models: string[];
  default_tts_model: string;
  /** The voice picker: models (newest first) with their voices. */
  tts_catalog: TtsModel[];
  /** The line a voice says on Play, by language. */
  voice_samples: Record<string, string>;
  default_max_duration_secs: number;
  greeting_max_chars: number;
  call_hours: { enforced: boolean; start_hour: number; end_hour: number; timezone: string; open_now: boolean };
  embedding_model_ready: boolean;
  /** Appointment booking can be switched on (the platform's own organisation). */
  booking_available: boolean;
}

export type Role = "super_admin" | "org_admin" | "staff";

export interface OrgFeatures {
  ai: boolean;
  ivr: boolean;
  staff_calling: boolean;
  api: boolean;
}

export interface Org {
  id: string;
  name: string;
  slug: string;
  status: "active" | "suspended";
  features: OrgFeatures;
  max_concurrent_calls: number;
}

/** GET /v1/me. */
export interface Me {
  /** super_admin | org_admin | staff, or root / api_key for keys. */
  role: Role | "root" | "api_key";
  platform: boolean;
  user: { id: string; username: string; display_name: string; role: Role; phone: string | null } | null;
  scopes: string[] | null;
  org: Org;
  orgs: { id: string; name: string; slug: string; status: string }[] | null;
  api_base_url: string;
  /** Admins get the full account; staff only `mode`, `low` and `blocked`. */
  billing: Partial<BillingAccount> & Pick<BillingAccount, "mode" | "low" | "blocked">;
}

export type BillingMode = "prepaid" | "postpaid";

/** ₹ before GST. */
export interface Rates {
  ai_per_min: number;
  staff_per_min: number;
  ivr_per_min: number;
  /** 60 = per started minute, 1 = per second. */
  pulse_secs: number;
  number_rental_per_month: number;
  gst_percent: number;
}

export interface BillingAccount {
  mode: BillingMode;
  /** Prepaid: money left. Postpaid: negative = owed. */
  balance: number;
  /** Postpaid: how far below zero the balance may go; null = no limit. */
  credit_limit: number | null;
  /** What can still be spent; null = no limit. */
  available: number | null;
  low_balance: number;
  low: boolean;
  blocked: boolean;
  /** Effective rates. */
  rates: Rates;
  /** The organisation's own overrides of the default card. */
  custom_rates: Partial<Rates> | null;
}

export interface MonthUsage {
  month: string;
  charged_calls: number;
  by_kind: { kind: ChargeKind; label: string; calls: number; minutes: number; billed_minutes: number; amount: number }[];
  /** Numbers rented this month and their rent, GST included. */
  numbers: number;
  number_rental: number;
  gst: number;
  total: number;
  credited: number;
}

export interface BillingSummary extends BillingAccount {
  currency: "INR";
  /** Set aside for calls in progress; not charged yet. */
  held: number;
  this_month: MonthUsage;
}

export type LedgerKind = "call" | "number_rental" | "topup" | "adjustment";

export interface LedgerEntry {
  id: string;
  kind: LedgerKind;
  /** Signed: charges negative. */
  amount: number;
  balance_after: number;
  note: string;
  at: string;
  call_id: string | null;
  to: string | null;
  lead_name: string | null;
  duration_secs: number | null;
}

export interface LedgerPage {
  total: number;
  limit: number;
  offset: number;
  entries: LedgerEntry[];
}

export interface BillingOverview {
  month: string;
  default_rates: Rates;
  orgs: {
    id: string;
    name: string;
    slug: string;
    status: string;
    account: BillingAccount;
    calls: number;
    charged: number;
    charged_excl_gst: number;
    real_cost_excl_gst: number;
    margin_excl_gst: number;
  }[];
  totals: { charged: number; charged_excl_gst: number; real_cost_excl_gst: number; margin_excl_gst: number };
}

export interface User {
  id: string;
  username: string;
  display_name: string;
  role: Role;
  phone: string | null;
  active: boolean;
  last_login_at: string | null;
  created_at: string;
}

export interface ApiKey {
  id: string;
  name: string;
  prefix: string;
  scopes: string[];
  created_at: string;
  last_used_at: string | null;
  revoked_at: string | null;
  /** Only in the create response. */
  key?: string;
}

export interface OrgSummary extends Org {
  created_at: string;
  users: number;
  calls_30d: number;
  billing: BillingAccount;
}

/** What happens next on an inbound call (a number's route, a menu key). */
export type IvrAction =
  | { type: "menu"; id: string }
  | { type: "agent"; id: string; greeting?: string }
  | { type: "team"; id: string }
  | { type: "message"; text: string }
  | { type: "voicemail"; prompt?: string }
  | { type: "hangup" };

export interface IvrOption {
  digit: string;
  label: string;
  action: IvrAction;
}

export interface IvrMenu {
  id: string;
  name: string;
  language: string;
  voice: string | null;
  prompt: string;
  options: IvrOption[];
  no_input: IvrAction;
  invalid_text: string;
  repeats: number;
  timeout_secs: number;
  updated_at: string;
}

export interface PhoneNumber {
  id: string;
  org_id: string | null;
  org_name: string | null;
  number: string;
  label: string;
  /** null = calls to it are not answered. */
  route: IvrAction | null;
  updated_at: string;
}

export interface AdminNumbers {
  numbers: PhoneNumber[];
  plivo_configured: boolean;
  answer_url: string;
  hangup_url: string;
}

export interface TeamMember {
  id: string;
  name: string;
  has_phone: boolean;
  active: boolean;
}

export interface Team {
  id: string;
  name: string;
  strategy: "least_calls" | "ring_all";
  offer_secs: number;
  phone_ring_secs: number;
  max_wait_secs: number;
  direct_ring: boolean;
  fallback: IvrAction;
  members: TeamMember[];
}

export interface LiveStage {
  name: "dialing" | "ringing" | "menu" | "queue" | "offered" | "ringing_staff" | "talking" | "ai" | "message" | "voicemail";
  user_id?: string;
  user_name?: string;
  until_ms?: number;
  since_ms: number;
}

export interface LiveCall {
  call_id: string;
  direction: CallDirection;
  number: string;
  name: string;
  business_number: string | null;
  answered_at: string | null;
  agent_name: string | null;
  ivr_label: string | null;
  stage: LiveStage;
}

export interface LiveStaff {
  user_id: string;
  name: string;
  online: boolean;
  busy: "offered" | "ringing" | "on_call" | null;
  call_id: string | null;
  calls_today: number;
  idle_secs: number | null;
}

export interface LiveBoard {
  now_ms: number;
  calls: LiveCall[];
  staff: LiveStaff[];
}

/** A waiting call shown on a staff screen. */
export interface DeskOffer {
  offer_id: string;
  call_id: string;
  caller: string;
  business_number: string;
  label: string | null;
  team: string;
  expires_ms: number;
  secs: number;
}

/** The person's own call, as the desk sees it. */
export interface DeskCallState {
  call_id: string;
  state: "ringing_you" | "dialing_customer" | "connected" | "missed" | "ended";
  caller?: string;
  to?: string;
  reason?: string;
  /** Browser clock when the call connected (set by the desk). */
  since_ms?: number;
}

/** One organisation at one moment (GET /v1/metrics). */
export interface OrgMetricSample {
  t: number;
  calls: number;
  stages: Partial<Record<string, number>>;
  staff_connected: number;
  staff_online: number;
  staff_busy: number;
  held_rupees: number;
}

/** The whole server at one moment (platform admin only). */
export interface ServerMetricSample extends OrgMetricSample {
  cpu_cores: number;
  memory_bytes: number;
  staff_legs: number;
  screens: number;
  db_in_use: number;
  db_idle: number;
  http_rps: number;
  http_5xx_per_min: number;
  http_avg_ms: number;
  open_fds: number;
}

export interface MetricsResponse {
  interval_secs: number;
  org: { id: string; samples: OrgMetricSample[] };
  server: {
    limits: { cpu_cores: number; memory_bytes: number | null; db_max: number; uptime_secs: number; version: string };
    samples: ServerMetricSample[];
    orgs: {
      id: string;
      name: string | null;
      calls: number;
      stages: Partial<Record<string, number>>;
      staff_connected: number;
      staff_online: number;
      staff_busy: number;
      held_rupees: number;
    }[];
  } | null;
}

export interface RelayFlow {
  lost_percent: number;
  dropped: number;
  gaps: number;
  worst_gap_ms: number;
}

export interface RelayStats {
  secs: number;
  to_staff: RelayFlow;
  to_customer: RelayFlow;
}

export interface Contact {
  id: string;
  /** E.164; only the last 4 digits for read-only keys. */
  phone: string;
  name: string;
  location: string | null;
  email: string | null;
  tags: string[];
  notes: string | null;
  /** Other imported columns (event date, occasion, guests…). */
  details: Record<string, string>;
  source: "manual" | "import" | "campaign";
  created_at: string;
  updated_at: string;
  calls: number;
  last_call_at: string | null;
  last_interest: string | null;
  /** Campaigns this number is in. */
  campaigns: number;
}

export interface ContactList {
  total: number;
  limit: number;
  offset: number;
  tags: { tag: string; contacts: number }[];
  contacts: Contact[];
}

export interface ContactCall {
  call_id: string;
  created_at: string;
  direction: "outbound" | "inbound";
  status: CallStatus;
  duration_secs: number | null;
  agent_name: string | null;
  interest_level: string | null;
  summary: string | null;
  name: string | null;
  outcome: string | null;
  fields: Record<string, unknown>;
  end_reason: string | null;
  handled_by: string;
}

export interface ContactDetail extends Omit<Contact, "campaigns"> {
  history: ContactCall[];
  campaigns: {
    lead_id: string;
    campaign_id: string;
    campaign_name: string;
    status: string;
    attempts: number;
    quality: "hot" | "warm" | "cold" | null;
    outcome: string | null;
    result: { summary?: string | null; event_date?: string | null; occasion?: string | null; guests?: string | null } | null;
    updated_at: string;
  }[];
}

export type CampaignStatus = "draft" | "running" | "paused" | "done" | "cancelled";
export type LeadStatus = "pending" | "calling" | "retry" | "done" | "no_answer" | "failed" | "skipped";

export interface Campaign {
  id: string;
  name: string;
  agent_id: string | null;
  agent_name: string | null;
  status: CampaignStatus;
  /** Why it paused itself (balance ran out, agent deleted…). */
  pause_reason: string | null;
  max_attempts: number;
  retry_gap_mins: number;
  concurrency: number;
  simulated: boolean;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  counts: Record<LeadStatus | "total" | "hot" | "warm" | "cold", number>;
}

export interface CampaignLead {
  id: string;
  contact_id: string | null;
  phone: string;
  name: string;
  /** What the import knew: location, event_date, occasion, guests, notes… */
  context: Record<string, string>;
  status: LeadStatus;
  attempts: number;
  next_attempt_at: string | null;
  last_attempt_at: string | null;
  last_call_id: string | null;
  outcome: string | null;
  quality: "hot" | "warm" | "cold" | null;
  result: {
    call_id: string;
    name: string | null;
    location: string | null;
    event_date: string | null;
    occasion: string | null;
    guests: string | null;
    summary: string | null;
    interest_level: string | null;
    duration_secs: number | null;
    fields: Record<string, unknown>;
  } | null;
  error: string | null;
  updated_at: string;
}

export interface CampaignEstimate {
  leads: number;
  low: number;
  high: number;
  per_answered_call: number;
  answer_rate: { low: number; high: number };
  talk_secs: { low: number; high: number };
  from_history: boolean;
  first_round_secs: number;
  concurrency: number;
  max_attempts: number;
  retry_gap_mins: number;
  rates: { per_min: number; pulse_secs: number; gst_percent: number };
  call_hours: { start: number; end: number; timezone: string } | null;
  available: number | null;
  wallet: "ok" | "tight" | "short";
}
