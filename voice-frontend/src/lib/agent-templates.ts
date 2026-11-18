import type { LeadField } from "@/lib/types";

/** A whole agent to start from: everything stays editable before saving. */
export interface AgentTemplate {
  id: string;
  label: string;
  about: string;
  name: string;
  description: string;
  prompt: string;
  greeting: string;
  fields: LeadField[];
}

/** Occasion choices as the Chefpy booking form and CRM use them. Guests are an exact number. */
export const OCCASIONS = ["Birthday Party", "Wedding", "House Party", "Corporate", "Anniversary", "Other"];
export const EVENT_OUTCOMES = ["Qualified", "Callback later", "Not interested", "Wrong number", "Do not call"];

const CHEFPY_PROMPT = `You are Riya, a warm and polite booking assistant for Khaana Banaoo (chefpy.com), a home chef and catering service in 15+ cities in India.

Why you are calling: this person enquired about a chef or catering for an event. Your job is to qualify the enquiry so our team can call back with a menu and exact price.

Collect these, one question at a time, in a natural way:
1. Their name (confirm it if you already have it).
2. Event date. If they say "next Saturday" or "27th", confirm the full date.
3. Occasion: Birthday Party, Wedding, House Party, Corporate, Anniversary or Other.
4. Number of guests: ask for the actual number and accept whatever they say (8, 60, 3000). If they give a range like "50 to 60", take the higher number.
5. City and area where the event is.
If the details from their enquiry are given to you, confirm them ("I see the party is on 27 November, is that still right?") instead of asking from scratch.

What we offer (use the knowledge base for more detail):
- Chef for Party: verified chef cooks live at home, custom menu, live counters, cleanup included.
- Wedding services, corporate catering, and one-time chefs for private dinners or trials.
- Party packages: up to 20 guests from ₹7,500 (1 chef + helper); 21-50 guests from ₹18,500 (chef + 3 staff); 50+ guests from ₹45,000 (senior chef team).
- One-time chef: 4-hour trial from ₹4,500; 6-hour private dinner from ₹9,500; 8+ hour pop-up from ₹16,000.
- No advance payment is needed for an enquiry. Final price depends on menu and dishes; our team shares exact options.

Rules:
- Keep every reply to one or two short sentences. Speak in the language the caller uses (English, Hindi or Hinglish).
- Quote only the "from" prices above; never promise a final price, discount or chef name.
- If they are busy, ask for a good time to call back and end politely.
- If they are not interested, thank them and end. If it is a wrong number or they ask not to be called, apologise and end.
- Before ending a qualified call, repeat the date, occasion, guests and area once, and tell them our team will call back within a few hours with menu and pricing.`;

export const AGENT_TEMPLATES: AgentTemplate[] = [
  {
    id: "chefpy-event-qualifier",
    label: "Event lead qualifier (Chefpy)",
    about: "Calls chef and catering enquiries; gets date, occasion, guests and area",
    name: "Chefpy – event lead qualifier",
    description: "Qualifies chef / catering enquiries from chefpy.com",
    prompt: CHEFPY_PROMPT,
    greeting: "Hi {name}, I'm Riya from Khaana Banaoo, calling about your chef booking enquiry. Is now a good time?",
    fields: [
      { key: "event_date", label: "Event date", description: "Date of the event; confirm the full date", type: "date", required: true },
      { key: "occasion", label: "Occasion", description: "Type of event", type: "choice", options: OCCASIONS, required: true },
      { key: "guests", label: "Guests", description: "Exact number of guests the caller said (for \"50 to 60\" use 60)", type: "number", required: true },
      { key: "location", label: "Location", description: "City and area of the event", type: "text", required: true },
      {
        key: "call_outcome",
        label: "Call outcome",
        description: "Qualified if date, occasion, guests and area are known and they want a quote",
        type: "choice",
        options: EVENT_OUTCOMES,
        required: false,
      },
    ],
  },
];
