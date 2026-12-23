//! Settings page: pick the model from what each provider really offers, save
//! keys, order fallbacks, and tune behaviour. Three tabs: Model, Behaviour,
//! Learned.

use super::{App, Job, Msg, ACCENT, BORDER, CARD, CARD_HI, ERR, MUTED, OK, TEXT, WARN};
use eframe::egui::{self, RichText};
use std::collections::{HashMap, HashSet};
use windfall_core::{Config, Mode};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Model,
    Behaviour,
    Learned,
}

/// A provider row: id, display name, cloud (needs a key) or local.
pub const PROVIDERS: &[(&str, &str, bool)] = &[
    ("gemini", "Google Gemini", true),
    ("anthropic", "Anthropic Claude", true),
    ("openai", "OpenAI", true),
    ("openrouter", "OpenRouter", true),
    ("deepseek", "DeepSeek", true),
    ("groq", "Groq", true),
    ("xai", "xAI", true),
    ("mistral", "Mistral", true),
    ("ollama", "Ollama (this PC)", false),
    ("lmstudio", "LM Studio (this PC)", false),
    ("openai-compatible", "OpenAI-compatible server", false),
];

/// Models that cannot drive a desktop (speech, images, music, transcription…).
fn usable(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    !["tts", "image", "transcribe", "lyria", "banana", "robotics", "deep-research", "embed", "whisper", "dall-e", "audio", "moderation"]
        .iter()
        .any(|w| m.contains(w))
}

/// Sort key: "-latest" aliases first, then all numeric version segments found
/// (skipping parameter-size suffixes like `31b`/`8b`, so `claude-3-7` sorts
/// above `claude-3-5` and `gemma-4-31b-it` doesn't jump over `gemini-4-*`).
fn version_key(model: &str) -> (bool, Vec<u32>) {
    let latest = model.contains("latest");
    let mut nums = Vec::new();
    let bytes = model.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let next = bytes.get(i).copied().unwrap_or(b' ').to_ascii_lowercase();
            let is_size = matches!(next, b'b' | b'm') && !bytes.get(i + 1).is_some_and(u8::is_ascii_alphanumeric);
            if !is_size {
                if let Ok(n) = model[start..i].parse::<u32>() {
                    nums.push(n);
                }
            }
        } else {
            i += 1;
        }
    }
    (latest, nums)
}

pub struct Panel {
    pub tab: Tab,
    pub vendor: String,
    pub model: String,
    pub draft: Config,
    pub models: HashMap<String, Result<Vec<String>, String>>,
    pub loading: HashSet<String>,
    pub key_cache: HashMap<String, bool>,
    pub lessons_cache: Vec<windfall_agent::learn::Lesson>,
    pub recipes_cache: Vec<windfall_agent::knowledge::Recipe>,
    pub learned_dirty: bool,
    pub rotate_key: bool,
    pub rotate_gemini_key: bool,
    pub show_all: bool,
    pub key_input: String,
    pub gemini_key_input: String,
    pub search: String,
    pub fallbacks: Vec<String>,
    pub auto_fallback: bool,
}

impl Panel {
    pub fn from_config(cfg: &Config) -> Panel {
        let (vendor, model) = cfg.provider.split_once(':').map(|(v, m)| (v.to_string(), m.to_string())).unwrap_or((cfg.provider.clone(), String::new()));
        let mut p = Panel {
            tab: Tab::Model,
            vendor,
            model,
            draft: cfg.clone(),
            models: HashMap::new(),
            loading: HashSet::new(),
            key_cache: HashMap::new(),
            lessons_cache: Vec::new(),
            recipes_cache: Vec::new(),
            learned_dirty: true,
            rotate_key: false,
            rotate_gemini_key: false,
            show_all: false,
            key_input: String::new(),
            gemini_key_input: String::new(),
            search: String::new(),
            fallbacks: cfg.fallbacks.iter().filter(|f| !f.eq_ignore_ascii_case("auto")).cloned().collect(),
            auto_fallback: cfg.fallbacks.iter().any(|f| f.eq_ignore_ascii_case("auto")),
        };
        p.refresh_keys();
        p
    }

    pub fn refresh_keys(&mut self) {
        self.key_cache.clear();
        for &(id, _, cloud) in PROVIDERS {
            if cloud {
                let ok = windfall_llm::key_env(id).and_then(crate::key_lookup).is_some_and(|k| !k.trim().is_empty());
                self.key_cache.insert(id.to_string(), ok);
            }
        }
    }

    pub fn has_key(&self, vendor: &str) -> bool {
        self.key_cache.get(vendor).copied().unwrap_or(false)
    }

    pub fn refresh_learned(&mut self) {
        self.lessons_cache = windfall_agent::learn::lessons();
        self.recipes_cache = windfall_agent::knowledge::recipes();
        self.learned_dirty = false;
    }

    pub fn spec(&self) -> String {
        if self.model.trim().is_empty() {
            self.vendor.clone()
        } else {
            format!("{}:{}", self.vendor, self.model.trim())
        }
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(title.to_uppercase()).size(11.0).color(MUTED).strong());
    ui.add_space(2.0);
}

fn frame() -> egui::Frame {
    egui::Frame::default().fill(CARD).stroke(egui::Stroke::new(1.0_f32, BORDER)).corner_radius(6).inner_margin(egui::Margin::symmetric(10, 8))
}

/// Segmented control: one bordered strip, the selected segment filled.
pub fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    let mut changed = false;
    egui::Frame::default().stroke(egui::Stroke::new(1.0_f32, BORDER)).corner_radius(6).inner_margin(egui::Margin::same(2)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.horizontal(|ui| {
            for (v, label) in options {
                let on = *value == *v;
                let b = egui::Button::new(RichText::new(*label).size(13.0).color(if on { TEXT } else { MUTED }))
                    .fill(if on { CARD_HI } else { egui::Color32::TRANSPARENT })
                    .stroke(egui::Stroke::NONE)
                    .corner_radius(4);
                if ui.add(b).clicked() && !on {
                    *value = *v;
                    changed = true;
                }
            }
        });
    });
    changed
}

impl App {
    fn load_models(&mut self, ctx: &egui::Context, vendor: &str) {
        if !self.sp.loading.insert(vendor.to_string()) {
            return;
        }
        let (cfg, tx, ctx, vendor) = (self.cfg.clone(), self.tx.clone(), ctx.clone(), vendor.to_string());
        std::thread::spawn(move || {
            let r = windfall_llm::list_models(&vendor, &cfg, &crate::key_lookup).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::Models(vendor, r));
            ctx.request_repaint();
        });
    }

    pub(super) fn settings_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Settings").size(18.0).strong());
            ui.add_space(8.0);
            segmented(ui, &mut self.sp.tab, &[(Tab::Model, "Model"), (Tab::Behaviour, "Behaviour"), (Tab::Learned, "Learned")]);
        });
        egui::ScrollArea::vertical().id_salt("settings").auto_shrink([false, false]).max_height(ui.available_height() - 44.0).show(ui, |ui| match self.sp.tab {
            Tab::Model => self.model_tab(ui, &ctx),
            Tab::Behaviour => self.behaviour_tab(ui),
            Tab::Learned => self.learned_tab(ui),
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let save = egui::Button::new(RichText::new("Save").color(egui::Color32::BLACK)).fill(ACCENT).corner_radius(6);
            if ui.add(save).clicked() {
                self.save_settings();
            }
            if ui.button("Cancel").clicked() {
                self.sp = Panel::from_config(&self.cfg);
                self.settings = false;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(Config::path().display().to_string()).size(11.0).color(MUTED));
            });
        });
    }

    fn save_settings(&mut self) {
        let mut next = self.sp.draft.clone();
        next.provider = self.sp.spec();
        let mut fb = Vec::new();
        if self.sp.auto_fallback {
            fb.push("auto".to_string());
        }
        fb.extend(self.sp.fallbacks.iter().cloned());
        next.fallbacks = fb;
        if !next.allow_drive && self.mode == Mode::Drive {
            self.mode = Mode::Background;
        }
        next.mode = self.mode;
        self.cfg = next;
        match self.cfg.save() {
            Ok(()) => self.status = format!("Saved · model {}", self.cfg.provider),
            Err(e) => self.status = format!("could not save config: {e}"),
        }
        self.sp.rotate_key = false;
        self.sp.rotate_gemini_key = false;
        self.planner = Err("loading model…".into());
        let _ = self.jobs.send(Job::SetConfig(Box::new(self.cfg.clone())));
        let _ = self.jobs.send(Job::SetMode(self.mode));
        self.settings = false;
    }

    fn model_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let ready = |id: &str, cloud: bool, sp: &Panel| if cloud { sp.has_key(id) } else { matches!(sp.models.get(id), Some(Ok(_))) };
        let connected: Vec<(&str, &str, bool)> = PROVIDERS.iter().copied().filter(|&(id, _, cloud)| ready(id, cloud, &self.sp) || self.sp.vendor == id).collect();
        let others: Vec<(&str, &str, bool)> = PROVIDERS.iter().copied().filter(|p| !connected.contains(p)).collect();
        section(ui, "Provider");
        frame().show(ui, |ui| {
            for &(id, name, cloud) in &connected {
                self.provider_row(ui, ctx, id, name, cloud);
            }
            if connected.is_empty() {
                ui.label(RichText::new("No provider connected yet: open the list below and add a key, or start Ollama.").color(MUTED));
            }
            egui::CollapsingHeader::new(RichText::new(format!("Connect another provider ({})", others.len())).size(12.5).color(MUTED))
                .id_salt("more-providers")
                .show(ui, |ui| {
                    for &(id, name, cloud) in &others {
                        self.provider_row(ui, ctx, id, name, cloud);
                    }
                    ui.label(RichText::new("Local servers show as running once they answer; pick one to check.").size(11.5).color(MUTED));
                });
        });

        let vendor = self.sp.vendor.clone();
        let cloud = PROVIDERS.iter().find(|p| p.0 == vendor).map(|p| p.2).unwrap_or(true);
        let key_saved = self.sp.has_key(&vendor);
        if cloud && (!key_saved || self.sp.rotate_key) {
            section(ui, "API key");
            let env = windfall_llm::key_env(&vendor).unwrap_or("API_KEY");
            frame().show(ui, |ui| {
                ui.label(RichText::new(format!("Stored in Windows Credential Manager as windfall:{env}. Never written to the config file.")).size(12.0).color(MUTED));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.sp.key_input).password(true).hint_text("Paste key").desired_width(ui.available_width() - 150.0));
                    if ui.button("Save key").clicked() && !self.sp.key_input.trim().is_empty() {
                        match windfall_win::credentials::write(env, self.sp.key_input.trim()) {
                            Ok(()) => {
                                self.status = format!("{env} saved");
                                self.sp.rotate_key = false;
        self.sp.rotate_gemini_key = false;
                                self.sp.refresh_keys();
                                self.sp.models.remove(&vendor);
                                self.sp.loading.remove(&vendor);
                                self.load_models(ctx, &vendor);
                            }
                            Err(e) => self.status = format!("could not save key: {e}"),
                        }
                        self.sp.key_input.clear();
                    }
                    if key_saved && ui.button("Cancel").clicked() {
                        self.sp.rotate_key = false;
        self.sp.rotate_gemini_key = false;
                        self.sp.key_input.clear();
                    }
                });
            });
        } else if cloud && key_saved {
            let env = windfall_llm::key_env(&vendor).unwrap_or("API_KEY");
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Key saved ({env})")).size(12.0).color(OK));
                if ui.small_button("Replace key").clicked() {
                    self.sp.rotate_key = true;
                }
                if ui.small_button("Delete key").clicked() {
                    match windfall_win::credentials::delete(env) {
                        Ok(()) => {
                            self.status = format!("{env} deleted");
                            self.sp.refresh_keys();
                            self.sp.models.remove(&vendor);
                        }
                        Err(e) => self.status = format!("could not delete key: {e}"),
                    }
                    self.sp.models.remove("gemini-live");
                    self.sp.loading.remove("gemini-live");
                }
            });
        }

        if !cloud || key_saved {
            section(ui, "Model");
            if !self.sp.models.contains_key(&vendor) && !self.sp.loading.contains(&vendor) {
                self.load_models(ctx, &vendor);
            }
            frame().show(ui, |ui| {
                let loading = self.sp.loading.contains(&vendor) && !self.sp.models.contains_key(&vendor);
                match self.sp.models.get(&vendor).cloned() {
                    _ if loading => {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(12.0).color(MUTED));
                            ui.label(RichText::new("Asking the provider which models you can use…").color(MUTED));
                        });
                    }
                    Some(Ok(list)) => {
                        let q = self.sp.search.trim().to_ascii_lowercase();
                        let mut shown: Vec<&String> = list.iter().filter(|m| (self.sp.show_all || usable(m)) && (q.is_empty() || m.to_ascii_lowercase().contains(&q))).collect();
                        shown.sort_by(|a, b| version_key(b).cmp(&version_key(a)).then(a.cmp(b)));
                        ui.add(egui::TextEdit::singleline(&mut self.sp.search).hint_text("Search models").desired_width(f32::INFINITY));
                        let current = if self.sp.model.is_empty() { "Choose a model".to_string() } else { self.sp.model.clone() };
                        egui::ComboBox::from_id_salt("model-pick").selected_text(current).width(ui.available_width() - 4.0).height(320.0).show_ui(ui, |ui| {
                            for m in shown {
                                ui.selectable_value(&mut self.sp.model, m.clone(), m.as_str());
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("{} models available", list.len())).size(12.0).color(MUTED));
                            ui.checkbox(&mut self.sp.show_all, RichText::new("include speech, image and music models").size(12.0));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Refresh").clicked() {
                                    self.sp.models.remove(&vendor);
                                    self.sp.loading.remove(&vendor);
                                }
                            });
                        });
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(format!("Could not list models: {}", e.chars().take(160).collect::<String>())).color(WARN));
                        ui.horizontal(|ui| {
                            ui.label("Model name");
                            ui.text_edit_singleline(&mut self.sp.model);
                            if ui.small_button("Retry").clicked() {
                                self.sp.models.remove(&vendor);
                                self.sp.loading.remove(&vendor);
                            }
                        });
                    }
                    None => {}
                }
                if self.sp.model.is_empty() && vendor != "anthropic" {
                    ui.label(RichText::new("Pick a model to use this provider.").size(12.0).color(WARN));
                }
            });
        }

        section(ui, "Gemini Live & Gemini Decision API");
        frame().show(ui, |ui| {
            if !self.sp.has_key("gemini") || self.sp.rotate_gemini_key {
                ui.label(RichText::new("Save a Gemini API key here to use Gemini Live voice and Gemini Decision 2 directly in the GUI (works with any main model).").size(12.0).color(MUTED));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.sp.gemini_key_input).password(true).hint_text("Paste GEMINI_API_KEY").desired_width(ui.available_width() - 150.0));
                    if ui.button("Save key").clicked() && !self.sp.gemini_key_input.trim().is_empty() {
                        match windfall_win::credentials::write("GEMINI_API_KEY", self.sp.gemini_key_input.trim()) {
                            Ok(()) => {
                                self.status = "GEMINI_API_KEY saved".into();
                                self.sp.rotate_gemini_key = false;
                                self.sp.refresh_keys();
                                self.sp.models.remove("gemini-live");
                                self.sp.loading.remove("gemini-live");
                            }
                            Err(e) => self.status = format!("could not save Gemini key: {e}"),
                        }
                        self.sp.gemini_key_input.clear();
                    }
                    if self.sp.has_key("gemini") && ui.button("Cancel").clicked() {
                        self.sp.rotate_gemini_key = false;
                        self.sp.gemini_key_input.clear();
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Key saved (GEMINI_API_KEY)").size(12.0).color(OK));
                    if ui.small_button("Replace key").clicked() {
                        self.sp.rotate_gemini_key = true;
                    }
                    if ui.small_button("Delete key").clicked() {
                        match windfall_win::credentials::delete("GEMINI_API_KEY") {
                            Ok(()) => {
                                self.status = "GEMINI_API_KEY deleted".into();
                                self.sp.refresh_keys();
                                self.sp.models.remove("gemini-live");
                                self.sp.loading.remove("gemini-live");
                            }
                            Err(e) => self.status = format!("could not delete Gemini key: {e}"),
                        }
                    }
                });
                if !self.sp.models.contains_key("gemini-live") && !self.sp.loading.contains("gemini-live") {
                    self.load_models(ctx, "gemini-live");
                }
                ui.label(RichText::new("Gemini Live voice model (used by the Live button):").size(12.0).color(MUTED));
                match self.sp.models.get("gemini-live").cloned() {
                    Some(Ok(list)) if !list.is_empty() => {
                        egui::ComboBox::from_id_salt("live-pick").selected_text(self.sp.draft.live_model.clone()).width(ui.available_width() - 4.0).show_ui(ui, |ui| {
                            for m in list.iter().filter(|m| !["translate", "transcribe", "robotics"].iter().any(|w| m.contains(w))) {
                                ui.selectable_value(&mut self.sp.draft.live_model, m.clone(), m.as_str());
                            }
                            if !list.iter().any(|m| m.contains("duplex")) {
                                ui.selectable_value(&mut self.sp.draft.live_model, "gemini-live-duplex-1".to_string(), "gemini-live-duplex-1 (full duplex, beta)");
                            }
                        });
                        if crate::live::duplex::is_duplex(&self.sp.draft.live_model) {
                            ui.label(
                                RichText::new("Full duplex beta: talk over it any time with headphones. In Google's beta it may skip tool calls.")
                                    .size(12.0)
                                    .color(WARN),
                            );
                        }
                    }
                    Some(Ok(_)) => {
                        ui.label(RichText::new("No Live models listed for this key; edit the name directly:").size(12.0).color(WARN));
                        ui.text_edit_singleline(&mut self.sp.draft.live_model);
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(format!("Could not list Live models: {}", e.chars().take(120).collect::<String>())).size(12.0).color(WARN));
                        ui.text_edit_singleline(&mut self.sp.draft.live_model);
                    }
                    None => {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(12.0).color(MUTED));
                            ui.label(RichText::new(format!("Checking Live models… ({})", self.sp.draft.live_model)).color(MUTED));
                        });
                    }
                }
                ui.add_space(6.0);
                ui.label(RichText::new("Gemini Decision model (fast control selection):").size(12.0).color(MUTED));
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.sp.draft.decide.model);
                    let mut m = match self.sp.draft.decide.mode.as_str() {
                        "on" => 2,
                        "off" => 0,
                        _ => 1,
                    };
                    if segmented(ui, &mut m, &[(0, "Off"), (1, "Shadow"), (2, "On")]) {
                        self.sp.draft.decide.mode = ["off", "shadow", "on"][m].to_string();
                    }
                });
            }
        });

        section(ui, "Fallbacks");
        frame().show(ui, |ui| {
            ui.label(
                RichText::new("Used in order when the model above hits a rate limit, quota, 404 or outage before answering.")
                    .size(12.0)
                    .color(MUTED),
            );
            ui.checkbox(&mut self.sp.auto_fallback, "Automatic: Claude if its key is saved, then Ollama if it is running");
            let mut remove = None;
            let mut swap = None;
            let n = self.sp.fallbacks.len();
            for (i, f) in self.sp.fallbacks.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{}.", i + 1)).color(MUTED));
                    ui.label(RichText::new(f).monospace());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Remove").clicked() {
                            remove = Some(i);
                        }
                        if i + 1 < n && ui.small_button("Down").clicked() {
                            swap = Some((i, i + 1));
                        }
                        if i > 0 && ui.small_button("Up").clicked() {
                            swap = Some((i, i - 1));
                        }
                    });
                });
            }
            if let Some(i) = remove {
                self.sp.fallbacks.remove(i);
            }
            if let Some((a, b)) = swap {
                self.sp.fallbacks.swap(a, b);
            }
            let spec = self.sp.spec();
            let can_add = !self.sp.model.is_empty() && spec != self.cfg.provider && !self.sp.fallbacks.contains(&spec);
            if ui.add_enabled(can_add, egui::Button::new(format!("Add {spec} as a fallback"))).on_disabled_hover_text("Pick a different provider and model above, then add it here; Save keeps your main model unless you choose it again.").clicked() {
                self.sp.fallbacks.push(spec);
                // Adding a fallback does not switch the main model.
                let keep = Panel::from_config(&self.cfg);
                self.sp.vendor = keep.vendor;
                self.sp.model = keep.model;
            }
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!("Main model when saved: {}", self.sp.spec()))
                .size(12.0)
                .color(if self.sp.spec() == self.cfg.provider { MUTED } else { ACCENT }),
        );
    }

    fn provider_row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: &str, name: &str, cloud: bool) {
        let selected = self.sp.vendor == id;
        let saved = self.sp.has_key(id);
        let (state, color) = if cloud {
            if saved {
                ("Key saved", OK)
            } else {
                ("No key", MUTED)
            }
        } else {
            match self.sp.models.get(id) {
                Some(Ok(m)) => (if m.is_empty() { "Running, no models" } else { "Running" }, OK),
                Some(Err(_)) => ("Not running", MUTED),
                None => ("On this PC", MUTED),
            }
        };
        ui.horizontal(|ui| {
            if ui.radio(selected, RichText::new(name).color(TEXT)).clicked() && !selected {
                self.sp.vendor = id.to_string();
                self.sp.model.clear();
                self.sp.key_input.clear();
                self.sp.rotate_key = false;
        self.sp.rotate_gemini_key = false;
                if !cloud || saved {
                    self.load_models(ctx, id);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(state).size(12.0).color(color));
            });
        });
    }

    fn behaviour_tab(&mut self, ui: &mut egui::Ui) {
        section(ui, "Control");
        frame().show(ui, |ui| {
            ui.checkbox(&mut self.sp.draft.allow_drive, "Allow Drive mode (real mouse and keyboard)");
            ui.checkbox(&mut self.sp.draft.safety.confirm_all, "Ask before every action");
            ui.checkbox(&mut self.sp.draft.agent.speak_replies, "Speak replies aloud");
        });
        section(ui, "Vision and Grounding");
        frame().show(ui, |ui| {
            ui.checkbox(&mut self.sp.draft.vision.set_of_marks, "Draw numbered #N badges on screenshots (Set-of-Marks)");
            ui.checkbox(&mut self.sp.draft.vision.ocr_fallback, "Use offline Windows OCR when app controls are missing");
            ui.add(egui::Slider::new(&mut self.sp.draft.vision.jpeg_quality, 50..=95).text("JPEG quality"));
        });
        section(ui, "Fast decisions (Gemini Decision 2)");
        frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Model");
                ui.text_edit_singleline(&mut self.sp.draft.decide.model);
            });
            let mut m = match self.sp.draft.decide.mode.as_str() {
                "on" => 2,
                "off" => 0,
                _ => 1,
            };
            if segmented(ui, &mut m, &[(0, "Off"), (1, "Measure only"), (2, "Act when sure")]) {
                self.sp.draft.decide.mode = ["off", "shadow", "on"][m].to_string();
            }
            ui.add(egui::Slider::new(&mut self.sp.draft.decide.min_confidence, 0.6..=0.99).text("act at confidence"));
            ui.checkbox(&mut self.sp.draft.decide.image, "Send the screenshot (slower, more accurate)");
            ui.label(RichText::new("Run `windfall decide-stats` to see how often it agreed with the main model.").size(12.0).color(MUTED));
        });
        section(ui, "Learning and storage");
        frame().show(ui, |ui| {
            ui.checkbox(&mut self.sp.draft.learn.replay, "Replay tasks done before without the model");
            ui.checkbox(&mut self.sp.draft.learn.lessons, "Use lessons in prompts");
            ui.checkbox(&mut self.sp.draft.learn.reflect, "Write lessons after hard tasks (one small model call)");
            ui.checkbox(&mut self.sp.draft.retention.keep_run_logs, "Keep raw task logs (otherwise condensed when Windfall closes)");
        });
    }

    fn learned_tab(&mut self, ui: &mut egui::Ui) {
        if self.sp.learned_dirty {
            self.sp.refresh_learned();
        }
        let fast = self.sp.recipes_cache.iter().filter(|r| windfall_agent::learn::replayable(r) && r.losses < 2).count();
        section(ui, "Summary");
        ui.horizontal(|ui| {
            ui.label(format!(
                "{} lessons · {} known tasks, {} replay without the model",
                self.sp.lessons_cache.iter().filter(|l| !l.retired).count(),
                self.sp.recipes_cache.len(),
                fast
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Refresh").clicked() {
                    self.sp.learned_dirty = true;
                }
            });
        });
        ui.label(RichText::new("Teach by typing a task that starts with “remember”, “from now on”, “always” or “never”.").size(12.0).color(MUTED));
        section(ui, "Lessons");
        let mut forget_id = None;
        frame().show(ui, |ui| {
            let live: Vec<_> = self.sp.lessons_cache.iter().filter(|l| !l.retired).collect();
            if live.is_empty() {
                ui.label(RichText::new("None yet.").color(MUTED));
            }
            for l in live.into_iter().rev() {
                ui.horizontal_wrapped(|ui| {
                    let who = if l.source == "you" { "You" } else { "Learned" };
                    ui.label(RichText::new(who).size(11.0).color(if l.source == "you" { ACCENT } else { OK }));
                    if l.app != "*" {
                        ui.label(RichText::new(&l.app).size(11.0).color(MUTED));
                    }
                    ui.label(&l.text);
                    if ui.small_button("Forget").clicked() {
                        forget_id = Some(l.id);
                    }
                });
            }
        });
        if let Some(id) = forget_id {
            let _ = windfall_agent::learn::forget_lesson(id);
            self.sp.learned_dirty = true;
        }
        section(ui, "Known tasks");
        frame().show(ui, |ui| {
            if self.sp.recipes_cache.is_empty() {
                ui.label(RichText::new("None yet.").color(MUTED));
            }
            for r in self.sp.recipes_cache.iter().rev().take(20) {
                ui.horizontal_wrapped(|ui| {
                    ui.label(&r.task);
                    ui.label(RichText::new(format!("{} · {} steps · {} runs", r.app, r.steps.len(), r.wins)).size(12.0).color(MUTED));
                    if r.losses >= 2 {
                        ui.label(RichText::new("hint only").size(11.0).color(ERR));
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn newest_models_first() {
        let mut v = vec!["gemini-2.5-pro", "gemini-4-hydrogen", "gemini-3.5-flash", "gemini-flash-latest", "gemma-4-31b-it"];
        v.sort_by(|a, b| super::version_key(b).cmp(&super::version_key(a)).then(a.cmp(b)));
        assert_eq!(v[0], "gemini-flash-latest");
        assert_eq!(v[1], "gemini-4-hydrogen");
        assert_eq!(*v.last().unwrap(), "gemini-2.5-pro");
        assert!(super::version_key("claude-3-7") > super::version_key("claude-3-5"));
        assert!(!super::usable("gemini-3.8-flash-tts") && super::usable("gemini-4-argon"));
    }
}
