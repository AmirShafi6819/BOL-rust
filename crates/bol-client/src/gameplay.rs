//! Client gameplay state for HUD, inventory, containers, crafting, chat,
//! commands, and server forms (`M4-002`, `M4-003`).
//!
//! All state transitions are driven by the verified protocol packets decoded in
//! `bol-session` (text, title, toast, container open/close, inventory
//! content/slot/data, item stack responses, modal forms, command output) and
//! produce ready-to-send packets (`TextPacket`, `CommandRequest`,
//! `ModalFormResponse`, `ItemStackRequestPacket`).

use std::collections::BTreeMap;

use bol_protocol::{
    CommandOrigin, CommandOutput, CommandRequest, ContainerClose, ContainerOpen, ContainerSetData,
    ContainerUiId, CraftingData, FullContainerName, ITEM_STACK_RESPONSE_OK, InventoryContent,
    InventorySlot, ItemDescriptor, ItemStack, ItemStackRequest, ItemStackRequestAction,
    ItemStackRequestPacket, ItemStackResponse, ItemStackResponsePacket, MAX_CRAFTING_RECIPES,
    ModalFormRequest, ModalFormResponse, RecipeWithTypeId, SetTitle, TextPacket, TextType,
    ToastRequest, UBlockPos, command_origin,
};

/// Main inventory window ID used by client-initiated container packets.
pub const WINDOW_ID_INVENTORY: u32 = 0;
/// Maximum chat/system messages retained in memory.
pub const MAX_CHAT_MESSAGES: usize = 200;
/// Maximum pending server forms retained.
pub const MAX_PENDING_FORMS: usize = 16;
/// Maximum toasts retained.
pub const MAX_TOASTS: usize = 32;
/// Maximum inventory/container slots accepted per window.
pub const MAX_WINDOW_SLOTS: usize = 256;
/// Default main inventory slot count (hotbar + inventory).
pub const MAIN_INVENTORY_SLOTS: usize = 36;
/// Maximum item stack responses retained for diagnostics.
pub const MAX_RETAINED_STACK_RESPONSES: usize = 64;
/// Ticks between `ContinueDestroyBlock` actions while the break button is held.
pub const BREAK_CONTINUE_INTERVAL_TICKS: u32 = 4;

/// One chat/system log line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLine {
    /// Sender name (empty for system/command output).
    pub source: String,
    /// Message text.
    pub message: String,
    /// Chat category.
    pub is_command: bool,
}

/// Bounded chat/system log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatLog {
    lines: Vec<ChatLine>,
}

impl ChatLog {
    /// Returns retained lines in arrival order.
    #[must_use]
    pub fn lines(&self) -> &[ChatLine] {
        &self.lines
    }

    /// Appends a line, evicting the oldest entry past [`MAX_CHAT_MESSAGES`].
    pub fn push(&mut self, line: ChatLine) {
        self.lines.push(line);
        if self.lines.len() > MAX_CHAT_MESSAGES {
            let overflow = self.lines.len() - MAX_CHAT_MESSAGES;
            self.lines.drain(..overflow);
        }
    }

    /// Applies a `Text` packet.
    pub fn apply_text(&mut self, packet: &TextPacket) {
        let is_command = packet.text_type == TextType::Object;
        let source = match packet.text_type {
            TextType::Chat
            | TextType::Whisper
            | TextType::Announcement
            | TextType::ObjectWhisper
            | TextType::ObjectAnnouncement => packet.source_name.clone(),
            _ => String::new(),
        };
        let translated = matches!(
            packet.text_type,
            TextType::Translation | TextType::Popup | TextType::JukeboxPopup
        ) || packet.needs_translation;
        let message = if translated {
            format_translation(&packet.message, &packet.parameters)
        } else {
            packet.message.clone()
        };
        self.push(ChatLine {
            source,
            message,
            is_command,
        });
    }

    /// Applies a `CommandOutput` packet's messages.
    pub fn apply_command_output(&mut self, packet: &CommandOutput) {
        for message in &packet.output_messages {
            let text = format_translation(&message.message, &message.parameters);
            self.push(ChatLine {
                source: String::new(),
                message: text,
                is_command: true,
            });
        }
    }
}

const MAX_TRANSLATED_BYTES: usize = 32 * 1024;
fn append_bounded(out: &mut String, text: &str) {
    let available = MAX_TRANSLATED_BYTES.saturating_sub(out.len());
    let mut n = available.min(text.len());
    while !text.is_char_boundary(n) {
        n -= 1;
    }
    out.push_str(&text[..n]);
}
/// Replaces Bedrock translation placeholders (`%1`..`%N`, `%s`, `%%`) with
/// `parameters`. When the template has no placeholders but parameters are
/// present, they are appended separated by spaces (legacy command output
/// behavior). Placeholders without a matching parameter are left untouched.
#[must_use]
pub fn format_translation(template: &str, parameters: &[String]) -> String {
    let mut out = String::with_capacity(template.len().min(MAX_TRANSLATED_BYTES));
    let mut chars = template.chars().peekable();
    let mut next_sequential = 0usize;
    let mut replaced = false;
    while let Some(ch) = chars.next() {
        if out.len() >= MAX_TRANSLATED_BYTES {
            break;
        }
        if ch != '%' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('%') => {
                chars.next();
                out.push('%');
            }
            Some('s') => {
                chars.next();
                if let Some(parameter) = parameters.get(next_sequential) {
                    append_bounded(&mut out, parameter);
                    next_sequential += 1;
                    replaced = true;
                } else {
                    out.push_str("%s");
                }
            }
            Some(next) if next.is_ascii_digit() => {
                let mut digits = String::new();
                while let Some(&digit) = chars.peek() {
                    if digit.is_ascii_digit() {
                        digits.push(digit);
                        chars.next();
                    } else {
                        break;
                    }
                }
                let index = digits.parse::<usize>().ok().filter(|index| *index >= 1);
                match index.and_then(|index| parameters.get(index - 1)) {
                    Some(parameter) => {
                        append_bounded(&mut out, parameter);
                        replaced = true;
                    }
                    None => {
                        out.push('%');
                        append_bounded(&mut out, &digits);
                    }
                }
            }
            _ => out.push('%'),
        }
    }
    if !replaced {
        for param in parameters {
            if !out.is_empty() {
                append_bounded(&mut out, " ");
            }
            append_bounded(&mut out, param);
        }
    }
    if out.len() > MAX_TRANSLATED_BYTES {
        out.pop();
    }
    out
}

/// Current title/subtitle/actionbar state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TitleState {
    /// Main title text.
    pub title: Option<String>,
    /// Subtitle text.
    pub subtitle: Option<String>,
    /// Action-bar text.
    pub actionbar: Option<String>,
    /// Fade-in ticks.
    pub fade_in_ticks: i32,
    /// Remain ticks.
    pub remain_ticks: i32,
    /// Fade-out ticks.
    pub fade_out_ticks: i32,
}

impl TitleState {
    /// Applies a `SetTitle` action type (`0` Clear, `1` Reset, `2` Title,
    /// `3` Subtitle, `4` ActionBar, `5` Durations, `6..=8` JSON variants).
    pub fn apply_set_title(&mut self, packet: &SetTitle) {
        match packet.action_type {
            0 => {
                self.title = None;
                self.subtitle = None;
                self.actionbar = None;
            }
            1 => {
                *self = Self::default();
            }
            2 | 6 => self.title = Some(packet.text.clone()),
            3 | 7 => self.subtitle = Some(packet.text.clone()),
            4 | 8 => self.actionbar = Some(packet.text.clone()),
            5 => {
                self.fade_in_ticks = packet.fade_in_duration;
                self.remain_ticks = packet.remain_duration;
                self.fade_out_ticks = packet.fade_out_duration;
            }
            _ => {}
        }
    }
}

/// Toast notification queue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToastQueue {
    toasts: Vec<(String, String)>,
}

impl ToastQueue {
    /// Applies a `ToastRequest` packet.
    pub fn apply(&mut self, packet: &ToastRequest) {
        self.toasts
            .push((packet.title.clone(), packet.message.clone()));
        if self.toasts.len() > MAX_TOASTS {
            let overflow = self.toasts.len() - MAX_TOASTS;
            self.toasts.drain(..overflow);
        }
    }

    /// Retained `(title, content)` toasts.
    #[must_use]
    pub fn toasts(&self) -> &[(String, String)] {
        &self.toasts
    }
}

/// Form kind derived from the server JSON payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormKind {
    /// `{"type":"modal","button1":...,"button2":...}` yes/no dialog.
    Modal,
    /// `{"type":"form","buttons":[...]}` menu form.
    Menu {
        /// Number of buttons in the form.
        button_count: usize,
    },
    /// `{"type":"custom_form","content":[...]}` custom form.
    Custom {
        /// Number of input elements.
        element_count: usize,
    },
    /// Unrecognized or malformed server form JSON.
    Unknown,
}

/// Pending server form request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingForm {
    /// Server form ID.
    pub form_id: u32,
    /// Raw JSON payload.
    pub form_data: String,
    /// Classified form kind.
    pub kind: FormKind,
}

/// Response submitted by the player for a pending form.
#[derive(Debug, Clone, PartialEq)]
pub enum FormResponse {
    /// Modal yes/no response.
    Modal(bool),
    /// Menu button index.
    Menu(usize),
    /// Custom form element values.
    Custom(Vec<serde_json::Value>),
    /// User closed the form (`0` UserClosed, `1` UserBusy).
    Cancel(u8),
}

/// Form UI queue and response validation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormQueue {
    forms: Vec<PendingForm>,
}

fn valid_answer(control: &serde_json::Value, answer: &serde_json::Value) -> bool {
    match control["type"].as_str() {
        Some("label" | "header" | "divider") => answer.is_null(),
        Some("input") => answer.is_string(),
        Some("toggle") => answer.is_boolean(),
        Some("dropdown" | "step_slider") => {
            let key = if control["type"] == "dropdown" {
                "options"
            } else {
                "steps"
            };
            matches!((control[key].as_array(),answer.as_u64()),(Some(options),Some(index)) if index<options.len() as u64)
        }
        Some("slider") => {
            matches!((control["min"].as_f64(),control["max"].as_f64(),answer.as_f64()),(Some(min),Some(max),Some(value)) if (min..=max).contains(&value))
        }
        _ => false,
    }
}
impl FormQueue {
    /// Classifies and queues a `ModalFormRequest`, replacing any older pending
    /// form with the same ID and evicting the oldest entry past the cap.
    pub fn apply_request(&mut self, packet: &ModalFormRequest) -> &PendingForm {
        let kind = classify_form_json(&packet.form_data);
        self.forms.retain(|form| form.form_id != packet.form_id);
        self.forms.push(PendingForm {
            form_id: packet.form_id,
            form_data: packet.form_data.clone(),
            kind,
        });
        if self.forms.len() > MAX_PENDING_FORMS {
            let overflow = self.forms.len() - MAX_PENDING_FORMS;
            self.forms.drain(..overflow);
        }
        self.forms.last().expect("just pushed")
    }

    /// Pending forms in arrival order.
    #[must_use]
    pub fn pending(&self) -> &[PendingForm] {
        &self.forms
    }

    /// Builds a validated `ModalFormResponse` for a pending form.
    pub fn respond(
        &mut self,
        form_id: u32,
        response: FormResponse,
    ) -> Result<ModalFormResponse, &'static str> {
        let index = self
            .forms
            .iter()
            .position(|form| form.form_id == form_id)
            .ok_or("unknown form id")?;
        let kind = self.forms[index].kind;
        let packet = match (kind, response) {
            (FormKind::Modal, FormResponse::Modal(value)) => ModalFormResponse {
                form_id,
                response_data: Some(if value { "true" } else { "false" }.to_owned()),
                cancel_reason: None,
            },
            (FormKind::Menu { button_count }, FormResponse::Menu(choice)) => {
                if choice >= button_count {
                    return Err("menu choice out of range");
                }
                ModalFormResponse {
                    form_id,
                    response_data: Some(choice.to_string()),
                    cancel_reason: None,
                }
            }
            (FormKind::Custom { element_count }, FormResponse::Custom(values)) => {
                if values.len() != element_count {
                    return Err("custom form response length mismatch");
                }
                let form: serde_json::Value = serde_json::from_str(&self.forms[index].form_data)
                    .map_err(|_| "invalid custom form")?;
                let controls = form["content"]
                    .as_array()
                    .ok_or("missing custom controls")?;
                if !controls
                    .iter()
                    .zip(&values)
                    .all(|(control, answer)| valid_answer(control, answer))
                {
                    return Err("invalid control value");
                }
                let encoded =
                    serde_json::to_string(&values).map_err(|_| "invalid form response")?;
                ModalFormResponse {
                    form_id,
                    response_data: Some(encoded),
                    cancel_reason: None,
                }
            }
            (_, FormResponse::Cancel(reason)) if reason <= 1 => ModalFormResponse {
                form_id,
                response_data: None,
                cancel_reason: Some(reason),
            },
            _ => return Err("form response does not match form kind"),
        };
        packet
            .encode()
            .map_err(|_| "form response exceeds wire limit")?;
        self.forms.remove(index);
        Ok(packet)
    }

    /// Discards a form without sending a response (e.g. after disconnect).
    pub fn clear(&mut self) {
        self.forms.clear();
    }
}

/// Classifies a form JSON payload. Payloads with a recognized `type` but a
/// missing or mistyped element array are treated as [`FormKind::Unknown`] so
/// the client never sends a response shaped for the wrong form type.
#[must_use]
pub fn classify_form_json(json: &str) -> FormKind {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return FormKind::Unknown;
    };
    match value.get("type").and_then(serde_json::Value::as_str) {
        Some("modal") => {
            if value
                .get("button1")
                .and_then(serde_json::Value::as_str)
                .is_some()
                && value
                    .get("button2")
                    .and_then(serde_json::Value::as_str)
                    .is_some()
            {
                FormKind::Modal
            } else {
                FormKind::Unknown
            }
        }
        Some("form") => match value.get("buttons").and_then(serde_json::Value::as_array) {
            Some(buttons)
                if buttons
                    .iter()
                    .all(|b| b.get("text").is_some_and(serde_json::Value::is_string)) =>
            {
                FormKind::Menu {
                    button_count: buttons.len(),
                }
            }
            _ => FormKind::Unknown,
        },
        Some("custom_form") => match value.get("content").and_then(serde_json::Value::as_array) {
            Some(content) => FormKind::Custom {
                element_count: content.len(),
            },
            None => FormKind::Unknown,
        },
        _ => FormKind::Unknown,
    }
}

/// One open inventory window.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowState {
    /// Window ID.
    pub window_id: u32,
    /// Container name.
    pub container: FullContainerName,
    /// Slots (bounded to [`MAX_WINDOW_SLOTS`]).
    pub slots: Vec<Option<ItemStack>>,
    /// Server stack IDs aligned with slots, zero for empty slots.
    pub stack_ids: Vec<i32>,
    /// Container integer properties (furnace/brewing stand).
    pub properties: BTreeMap<i32, i32>,
    /// Container type when opened via `ContainerOpen`.
    pub container_type: Option<u8>,
}

impl WindowState {
    fn new(window_id: u32) -> Self {
        let container = if window_id == WINDOW_ID_INVENTORY {
            FullContainerName::new(ContainerUiId::INVENTORY)
        } else {
            FullContainerName::new(ContainerUiId(0))
        };
        Self {
            window_id,
            container,
            slots: Vec::new(),
            stack_ids: Vec::new(),
            properties: BTreeMap::new(),
            container_type: None,
        }
    }
}

/// Inventory and container state driven by server packets.
#[derive(Debug, Clone, PartialEq)]
pub struct InventoryState {
    windows: BTreeMap<u32, WindowState>,
    responses: Vec<ItemStackResponse>,
    /// Currently selected hotbar slot (0..=8).
    pub selected_hotbar_slot: u8,
}

impl Default for InventoryState {
    fn default() -> Self {
        let mut windows = BTreeMap::new();
        let mut main = WindowState::new(WINDOW_ID_INVENTORY);
        main.slots = vec![None; MAIN_INVENTORY_SLOTS];
        main.stack_ids = vec![0; MAIN_INVENTORY_SLOTS];
        windows.insert(WINDOW_ID_INVENTORY, main);
        Self {
            windows,
            responses: Vec::new(),
            selected_hotbar_slot: 0,
        }
    }
}

impl InventoryState {
    /// Returns all open windows.
    #[must_use]
    pub fn windows(&self) -> &BTreeMap<u32, WindowState> {
        &self.windows
    }

    /// Returns one window.
    #[must_use]
    pub fn window(&self, window_id: u32) -> Option<&WindowState> {
        self.windows.get(&window_id)
    }

    /// Returns one slot item if present and non-null.
    #[must_use]
    pub fn slot(&self, window_id: u32, slot: usize) -> Option<&ItemStack> {
        self.windows
            .get(&window_id)?
            .slots
            .get(slot)?
            .as_ref()
            .filter(|item| !item.is_null())
    }

    /// Returns the item with its network identity, or a canonical empty hand.
    #[must_use]
    pub fn held_item(&self) -> bol_protocol::ItemStackWrapper {
        let slot = usize::from(self.hotbar_slot());
        let Some(item) = self.slot(WINDOW_ID_INVENTORY, slot) else {
            return bol_protocol::ItemStackWrapper::new(0, ItemStack::null());
        };
        let id = self.windows[&WINDOW_ID_INVENTORY].stack_ids[slot];
        bol_protocol::ItemStackWrapper::new(id, item.clone())
    }
    /// Applies `ContainerOpen`.
    pub fn apply_open(&mut self, packet: &ContainerOpen) {
        let window_id = u32::from(packet.window_id);
        if window_id != WINDOW_ID_INVENTORY
            && self
                .windows
                .get(&window_id)
                .is_some_and(|w| w.container_type.is_some())
        {
            self.windows.remove(&window_id);
        }
        let window = self
            .windows
            .entry(window_id)
            .or_insert_with(|| WindowState::new(window_id));
        window.container_type = Some(packet.container_type);
    }

    /// Applies `ContainerClose`, closing non-main windows.
    pub fn apply_close(&mut self, packet: &ContainerClose) {
        let id = u32::from(packet.window_id);
        if id != WINDOW_ID_INVENTORY {
            self.windows.remove(&id);
        }
    }

    fn packet_window(&mut self, id: u32) -> Result<&mut WindowState, &'static str> {
        // Open and close use byte IDs, while slot/content carry a VarUInt.
        if self.windows.len() >= 256 && !self.windows.contains_key(&id) {
            return Err("too many inventory windows");
        }
        Ok(self
            .windows
            .entry(id)
            .or_insert_with(|| WindowState::new(id)))
    }
    /// Applies `InventoryContent`, replacing the full slot array.
    pub fn apply_content(&mut self, packet: &InventoryContent) -> Result<(), &'static str> {
        if packet.items.len() > MAX_WINDOW_SLOTS {
            return Err("inventory content exceeds slot limit");
        }
        let window = self.packet_window(packet.window_id)?;
        window.container = packet.container_name;
        window.stack_ids = packet
            .items
            .iter()
            .map(|w| if w.stack.is_null() { 0 } else { w.stack_id })
            .collect();
        window.slots = packet
            .items
            .iter()
            .map(|wrapper| (!wrapper.stack.is_null()).then(|| wrapper.stack.clone()))
            .collect();
        Ok(())
    }

    /// Applies `InventorySlot`, growing the slot array (bounded) if needed.
    pub fn apply_slot(&mut self, packet: &InventorySlot) -> Result<(), &'static str> {
        let slot = usize::try_from(packet.inventory_slot).map_err(|_| "slot index out of range")?;
        if slot >= MAX_WINDOW_SLOTS {
            return Err("slot index exceeds limit");
        }
        let window = self.packet_window(packet.window_id)?;
        window.container = packet.container_name;
        if window.slots.len() <= slot {
            window.slots.resize(slot + 1, None);
            window.stack_ids.resize(slot + 1, 0);
        }
        window.stack_ids[slot] = if packet.item.stack.is_null() {
            0
        } else {
            packet.item.stack_id
        };
        window.slots[slot] = (!packet.item.stack.is_null()).then(|| packet.item.stack.clone());
        Ok(())
    }

    /// Applies `ContainerSetData`.
    pub fn apply_set_data(&mut self, packet: &ContainerSetData) -> Result<(), &'static str> {
        let window_id = u32::from(packet.window_id);
        let window = self
            .windows
            .entry(window_id)
            .or_insert_with(|| WindowState::new(window_id));
        if window.properties.len() >= MAX_WINDOW_SLOTS
            && !window.properties.contains_key(&packet.property)
        {
            return Err("container property map full");
        }
        window.properties.insert(packet.property, packet.value);
        Ok(())
    }

    /// Records an `ItemStackResponse`, keeping the newest responses and
    /// returning whether each request was accepted.
    pub fn apply_stack_response(&mut self, packet: &ItemStackResponsePacket) -> Vec<(i32, bool)> {
        let mut outcomes = Vec::with_capacity(packet.responses.len());
        for response in &packet.responses {
            outcomes.push((
                response.request_id,
                response.result == ITEM_STACK_RESPONSE_OK,
            ));
            self.responses.push(response.clone());
        }
        if self.responses.len() > MAX_RETAINED_STACK_RESPONSES {
            let overflow = self.responses.len() - MAX_RETAINED_STACK_RESPONSES;
            self.responses.drain(..overflow);
        }
        outcomes
    }

    /// Recent item stack responses.
    #[must_use]
    pub fn recent_responses(&self) -> &[ItemStackResponse] {
        &self.responses
    }

    /// Returns the currently selected hotbar slot.
    #[must_use]
    pub fn hotbar_slot(&self) -> u8 {
        self.selected_hotbar_slot
    }

    /// Sets the currently selected hotbar slot, clamped to 0..=8.
    pub fn set_hotbar_slot(&mut self, slot: u8) {
        self.selected_hotbar_slot = slot.min(8);
    }
}

/// A craftable recipe known to the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CraftRecipe {
    /// Recipe network ID.
    pub network_id: u32,
    /// Ingredient `(item id, meta)` keys. Shaped holes are `(0, 0)`.
    pub ingredients: Vec<(i32, i32)>,
    /// Output item `(id, meta, count)`.
    pub output: (i32, u32, u8),
    /// Shaped grid `(width, height)` when shaped; `None` for shapeless.
    pub grid: Option<(u8, u8)>,
}

/// Client-side recipe book with shapeless/shaped matching and craft request
/// construction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CraftingBook {
    recipes: Vec<CraftRecipe>,
}

impl CraftingBook {
    /// Adds or replaces a recipe by network ID, bounded by
    /// [`MAX_CRAFTING_RECIPES`].
    pub fn insert(&mut self, recipe: CraftRecipe) {
        if let Some(existing) = self
            .recipes
            .iter_mut()
            .find(|r| r.network_id == recipe.network_id)
        {
            *existing = recipe;
        } else if self.recipes.len() < MAX_CRAFTING_RECIPES {
            self.recipes.push(recipe);
        }
    }

    /// Returns all recipes.
    #[must_use]
    pub fn recipes(&self) -> &[CraftRecipe] {
        &self.recipes
    }

    /// Finds a recipe matching an unordered ingredient list (shapeless).
    #[must_use]
    pub fn match_shapeless(&self, items: &[(i32, i32)]) -> Option<&CraftRecipe> {
        let mut remaining = Vec::new();
        self.recipes.iter().find(|recipe| {
            if recipe.grid.is_some() || recipe.ingredients.len() != items.len() {
                return false;
            }
            remaining.clear();
            remaining.extend_from_slice(items);
            for wildcard in [false, true] {
                for &(id, meta) in &recipe.ingredients {
                    if (meta == 0x7fff) != wildcard {
                        continue;
                    }
                    let Some(index) = remaining
                        .iter()
                        .position(|&(actual, value)| id == actual && (wildcard || meta == value))
                    else {
                        return false;
                    };
                    remaining.swap_remove(index);
                }
            }
            true
        })
    }

    /// Finds a recipe matching a shaped grid of width `width` (row-major).
    #[must_use]
    pub fn match_shaped(&self, width: u8, items: &[(i32, i32)]) -> Option<&CraftRecipe> {
        self.recipes.iter().find(|recipe| {
            let Some((rw, rh)) = recipe.grid else {
                return false;
            };
            if rw != width || usize::from(rw) * usize::from(rh) != items.len() {
                return false;
            }
            recipe.ingredients.len() == items.len()
                && recipe
                    .ingredients
                    .iter()
                    .zip(items)
                    .all(|(&(id, meta), &(actual, value))| {
                        id == actual && (meta == value || meta == 0x7fff)
                    })
        })
    }

    /// Builds an `ItemStackRequestPacket` beginning a craft of `recipe_id`.
    pub fn craft_request(
        &self,
        recipe_id: u32,
        request_id: i32,
    ) -> Result<ItemStackRequestPacket, &'static str> {
        if request_id >= 0 || request_id & 1 == 0 {
            return Err("craft request ID must be negative and odd");
        }
        if !self.recipes.iter().any(|r| r.network_id == recipe_id) {
            return Err("unknown recipe network id");
        }
        Ok(ItemStackRequestPacket {
            requests: vec![ItemStackRequest {
                request_id,
                actions: vec![ItemStackRequestAction::CraftRecipe {
                    recipe_id,
                    repetitions: 1,
                }],
                filter_strings: Vec::new(),
                filter_string_cause: 0,
            }],
        })
    }
}

/// Player input parsed from the chat/command bar.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatInput {
    /// Plain chat message to send as `Text` (`0x09`).
    Chat(TextPacket),
    /// Slash command to send as `CommandRequest` (`0x4D`).
    Command(CommandRequest),
}

/// Parses chat-bar input: `/command ...` becomes a `CommandRequest`, anything
/// else becomes a chat `TextPacket` for `username`.
pub fn parse_chat_input(
    username: &str,
    input: &str,
    origin_uuid: [u8; 16],
    request_id: &str,
) -> Result<ChatInput, &'static str> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("empty chat input");
    }
    if let Some(command_line) = trimmed.strip_prefix('/') {
        if command_line.trim().is_empty() {
            return Err("empty command line");
        }
        Ok(ChatInput::Command(CommandRequest {
            command_line: command_line.to_owned(),
            origin: CommandOrigin {
                origin: command_origin::PLAYER,
                uuid: origin_uuid,
                request_id: request_id.to_owned(),
                player_unique_id: 0,
            },
            internal: false,
            version: 1,
        }))
    } else {
        Ok(ChatInput::Chat(TextPacket {
            text_type: TextType::Chat,
            needs_translation: false,
            source_name: username.to_owned(),
            message: trimmed.to_owned(),
            parameters: Vec::new(),
            xuid: String::new(),
            platform_chat_id: String::new(),
            filtered_message: String::new(),
        }))
    }
}

/// Outcome of reconciling a server `UpdateBlock` with a predicted break.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockBreakReconciliation {
    /// The predicted block was removed by the server.
    Broken,
    /// The server replaced the predicted block with a different state.
    Changed,
    /// The server kept the predicted block unchanged.
    Unchanged,
    /// The update did not target the predicted block.
    Unrelated,
}

/// Client-side state for one in-progress block break.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BlockBreakState {
    /// Predicted target block.
    pub target: Option<UBlockPos>,
    /// Hit face for the target.
    pub face: i32,
    /// Original runtime id before prediction.
    pub original_runtime_id: u32,
    /// Whether the break button is still held.
    pub held: bool,
    /// Number of continued-break ticks sent.
    pub progress_ticks: u32,
    last_continue_tick: Option<u32>,
}

impl BlockBreakState {
    /// Starts breaking `target`. Returns the previous target when it differs,
    /// so the caller can send an abort packet.
    pub fn start(
        &mut self,
        target: UBlockPos,
        face: i32,
        runtime_id: u32,
    ) -> Option<(UBlockPos, i32)> {
        let previous = if self.target != Some(target) {
            self.target.map(|position| (position, self.face))
        } else {
            None
        };
        self.target = Some(target);
        self.face = face;
        self.original_runtime_id = runtime_id;
        self.held = true;
        self.progress_ticks = 0;
        self.last_continue_tick = None;
        previous
    }

    /// Stops the current break and returns its target for a stop packet.
    pub fn stop(&mut self) -> Option<(UBlockPos, i32)> {
        let target = self.target.map(|position| (position, self.face));
        self.target = None;
        self.held = false;
        self.last_continue_tick = None;
        target
    }

    /// Returns a continue-break action when `tick` (a 20-TPS simulation tick
    /// counter) is at least [`BREAK_CONTINUE_INTERVAL_TICKS`] after the
    /// previous continue while the break button is held.
    pub fn continue_if_due(&mut self, tick: u32) -> Option<(UBlockPos, i32)> {
        if !self.held {
            return None;
        }
        let target = self.target?;
        if let Some(last) = self.last_continue_tick
            && tick.wrapping_sub(last) < BREAK_CONTINUE_INTERVAL_TICKS
        {
            return None;
        }
        self.last_continue_tick = Some(tick);
        self.progress_ticks = self.progress_ticks.saturating_add(1);
        Some((target, self.face))
    }

    /// Reconciles a server block update with the predicted break.
    ///
    /// `is_air` is resolved by the caller from the active block palette; the
    /// network runtime ID for air is server-palette dependent and is not
    /// assumed to be `0`.
    pub fn reconcile(
        &mut self,
        position: UBlockPos,
        new_runtime_id: u32,
        is_air: bool,
    ) -> BlockBreakReconciliation {
        let Some(target) = self.target else {
            return BlockBreakReconciliation::Unrelated;
        };
        if target != position {
            return BlockBreakReconciliation::Unrelated;
        }
        if is_air {
            self.target = None;
            self.held = false;
            self.last_continue_tick = None;
            BlockBreakReconciliation::Broken
        } else if new_runtime_id != self.original_runtime_id {
            self.target = None;
            self.held = false;
            self.last_continue_tick = None;
            BlockBreakReconciliation::Changed
        } else {
            BlockBreakReconciliation::Unchanged
        }
    }
}

/// Converts a protocol item descriptor into a numeric `(id, meta)` matching
/// key. Non-numeric descriptors return `None`; callers skip the whole recipe
/// rather than silently dropping ingredients.
fn descriptor_key(descriptor: Option<&ItemDescriptor>) -> Option<(i32, i32)> {
    match descriptor {
        Some(ItemDescriptor::IntIdMeta { id, meta }) => Some((i32::from(*id), i32::from(*meta))),
        _ => None,
    }
}

fn recipe_output(stack: &ItemStack) -> Option<(i32, u32, u8)> {
    (!stack.is_null() && stack.count > 0).then_some((stack.id, stack.meta, stack.count))
}

/// Aggregated client HUD/gameplay state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameplayState {
    /// Chat/system log.
    pub chat: ChatLog,
    /// Title state.
    pub title: TitleState,
    /// Toast queue.
    pub toasts: ToastQueue,
    /// Pending server forms.
    pub forms: FormQueue,
    /// Inventory/container state.
    pub inventory: InventoryState,
    /// Crafting recipe book.
    pub crafting: CraftingBook,
    /// In-progress block break state.
    pub block_break: BlockBreakState,
}

impl GameplayState {
    /// Applies a server `Text` packet.
    pub fn on_text(&mut self, packet: &TextPacket) {
        self.chat.apply_text(packet);
    }

    /// Applies a server `CommandOutput` packet.
    pub fn on_command_output(&mut self, packet: &CommandOutput) {
        self.chat.apply_command_output(packet);
    }

    /// Applies a server `SetTitle` packet.
    pub fn on_set_title(&mut self, packet: &SetTitle) {
        self.title.apply_set_title(packet);
    }

    /// Applies a server `ToastRequest` packet.
    pub fn on_toast(&mut self, packet: &ToastRequest) {
        self.toasts.apply(packet);
    }

    /// Applies a server `ContainerOpen` packet.
    pub fn on_container_open(&mut self, packet: &ContainerOpen) {
        self.inventory.apply_open(packet);
    }

    /// Applies a server `ContainerClose` packet.
    pub fn on_container_close(&mut self, packet: &ContainerClose) {
        self.inventory.apply_close(packet);
    }

    /// Applies a server `InventoryContent` packet.
    pub fn on_inventory_content(&mut self, packet: &InventoryContent) -> Result<(), &'static str> {
        self.inventory.apply_content(packet)
    }

    /// Applies a server `InventorySlot` packet.
    pub fn on_inventory_slot(&mut self, packet: &InventorySlot) -> Result<(), &'static str> {
        self.inventory.apply_slot(packet)
    }

    /// Applies a server `ContainerSetData` packet.
    pub fn on_container_set_data(&mut self, packet: &ContainerSetData) -> Result<(), &'static str> {
        self.inventory.apply_set_data(packet)
    }

    /// Records an `ItemStackResponse` packet.
    pub fn on_stack_response(&mut self, packet: &ItemStackResponsePacket) -> Vec<(i32, bool)> {
        self.inventory.apply_stack_response(packet)
    }

    /// Returns the selected hotbar slot.
    #[must_use]
    pub fn inventory_hotbar_slot(&self) -> u8 {
        self.inventory.hotbar_slot()
    }

    /// Sets the selected hotbar slot.
    pub fn set_inventory_hotbar_slot(&mut self, slot: u8) {
        self.inventory.set_hotbar_slot(slot);
    }

    /// Applies a server `CraftingData` packet to the crafting book.
    ///
    /// Recipes with non-numeric ingredient descriptors or no valid output are
    /// skipped as a whole so matching never observes a partial ingredient list.
    pub fn on_crafting_data(&mut self, packet: &CraftingData) {
        if packet.clean_recipes {
            self.crafting = CraftingBook::default();
        }
        for entry in &packet.recipes_with_type_ids {
            match entry {
                RecipeWithTypeId::Shaped(recipe) => {
                    let (Ok(width), Ok(height)) =
                        (u8::try_from(recipe.width), u8::try_from(recipe.height))
                    else {
                        continue;
                    };
                    let Some(output) = recipe.output.first().and_then(recipe_output) else {
                        continue;
                    };
                    if !(1..=3).contains(&width)
                        || !(1..=3).contains(&height)
                        || recipe.input.len() != usize::from(height)
                        || recipe
                            .input
                            .iter()
                            .any(|row| row.len() != usize::from(width))
                    {
                        continue;
                    }
                    let mut ingredients = Vec::new();
                    let mut supported = true;
                    for ingredient in recipe.input.iter().flatten() {
                        if ingredient.descriptor.is_some() && ingredient.count != 1 {
                            supported = false;
                            break;
                        }
                        if ingredient.descriptor.is_none() && ingredient.count == 0 {
                            ingredients.push((0, 0));
                            continue;
                        }
                        match descriptor_key(ingredient.descriptor.as_ref()) {
                            Some(key) => ingredients.push(key),
                            None => {
                                supported = false;
                                break;
                            }
                        }
                    }
                    if !supported || ingredients.iter().all(|&(id, _)| id == 0) {
                        continue;
                    }
                    self.crafting.insert(CraftRecipe {
                        network_id: recipe.recipe_net_id,
                        ingredients,
                        output,
                        grid: Some((width, height)),
                    });
                }
                RecipeWithTypeId::Shapeless(recipe) => {
                    let Some(output) = recipe.output.first().and_then(recipe_output) else {
                        continue;
                    };
                    if recipe.input.is_empty() || recipe.input.iter().any(|i| i.count != 1) {
                        continue;
                    }
                    let mut ingredients = Vec::with_capacity(recipe.input.len());
                    let mut supported = true;
                    for ingredient in &recipe.input {
                        match descriptor_key(ingredient.descriptor.as_ref()) {
                            Some(key) => ingredients.push(key),
                            None => {
                                supported = false;
                                break;
                            }
                        }
                    }
                    if !supported {
                        continue;
                    }
                    self.crafting.insert(CraftRecipe {
                        network_id: recipe.recipe_net_id,
                        ingredients,
                        output,
                        grid: None,
                    });
                }
                _ => {}
            }
        }
    }

    /// Queues a server form request.
    pub fn on_form_request(&mut self, packet: &ModalFormRequest) -> FormKind {
        self.forms.apply_request(packet).kind
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_protocol::{
        CommandOutputMessage, CraftingData, ItemDescriptor, ItemStackWrapper, RecipeIngredient,
        RecipeUnlockingRequirement, ShapedRecipe, ShapelessRecipe, Uuid, command_output_type,
    };

    fn text_packet(kind: TextType, source: &str, message: &str) -> TextPacket {
        TextPacket {
            text_type: kind,
            needs_translation: false,
            source_name: source.into(),
            message: message.into(),
            parameters: Vec::new(),
            xuid: String::new(),
            platform_chat_id: String::new(),
            filtered_message: String::new(),
        }
    }

    fn title(action_type: i32, text: &str) -> SetTitle {
        SetTitle {
            action_type,
            text: text.into(),
            fade_in_duration: 10,
            remain_duration: 20,
            fade_out_duration: 5,
            xuid: String::new(),
            platform_online_id: String::new(),
            filtered_message: String::new(),
        }
    }

    fn item(id: i32, count: u8) -> ItemStack {
        ItemStack {
            id,
            count,
            meta: 0,
            block_runtime_id: 0,
            raw_extra_data: Vec::new(),
        }
    }

    fn ingredient(id: i16, meta: i16) -> RecipeIngredient {
        RecipeIngredient {
            descriptor: Some(ItemDescriptor::IntIdMeta { id, meta }),
            count: 1,
        }
    }

    #[test]
    fn translation_expansion_respects_utf8_budget() {
        let output = format_translation(&"%1".repeat(1024), &["星".repeat(10000)]);
        assert!(output.len() <= MAX_TRANSLATED_BYTES);
        assert!(output.len() >= MAX_TRANSLATED_BYTES - 3);
        assert_eq!(format_translation("%% %s %1", &[]), "% %s %1");
    }

    #[test]
    fn continue_break_wraps_at_tick_boundary() {
        let mut state = BlockBreakState::default();
        state.start(UBlockPos::new(0, 0, 0), 1, 2);
        assert!(state.continue_if_due(u32::MAX - 1).is_some());
        assert!(state.continue_if_due(0).is_none());
        assert!(state.continue_if_due(2).is_some());
    }

    #[test]
    fn custom_controls_validate_types_and_indices() {
        use serde_json::json;
        let mut forms = FormQueue::default();
        forms.apply_request(&ModalFormRequest{form_id:10,form_data:json!({"type":"custom_form","content":[{"type":"toggle"},{"type":"dropdown","options":["A"]},{"type":"slider","min":1,"max":5},{"type":"label"}]}).to_string()});
        for (a, b, c) in [(json!(1), 0, 1), (json!(true), 1, 2), (json!(true), 0, 6)] {
            assert!(
                forms
                    .respond(
                        10,
                        FormResponse::Custom(vec![a, json!(b), json!(c), json!(null)])
                    )
                    .is_err()
            );
        }
        assert!(
            forms
                .respond(
                    10,
                    FormResponse::Custom(vec![json!(true), json!(0), json!(5), json!(null)])
                )
                .is_ok()
        );
    }

    #[test]
    fn oversized_response_can_be_retried() {
        let mut q = FormQueue::default();
        q.apply_request(&ModalFormRequest {
            form_id: 7,
            form_data: r#"{"type":"custom_form","content":[{"type":"input"}]}"#.into(),
        });
        assert!(
            q.respond(7, FormResponse::Custom(vec!["x".repeat(1_048_576).into()]))
                .is_err()
        );
        assert!(
            q.respond(7, FormResponse::Custom(vec!["ok".into()]))
                .is_ok()
        );
    }

    #[test]
    fn malformed_menu_entries_are_not_selectable() {
        assert_eq!(
            classify_form_json(r#"{"type":"form","buttons":[{"text":1}]}"#),
            FormKind::Unknown
        );
    }

    #[test]
    fn window_budget_preserves_updates_to_existing_windows() {
        let mut state = InventoryState::default();
        for id in 1..256 {
            state.packet_window(id).unwrap();
        }
        assert!(state.packet_window(u32::MAX).is_err());
        assert!(state.packet_window(0).is_ok());
        assert_eq!(state.windows().len(), 256);
    }

    #[test]
    fn reopening_window_drops_old_properties() {
        let mut inventory = InventoryState::default();
        let open = ContainerOpen {
            window_id: 3,
            container_type: 0,
            container_position: UBlockPos::new(0, 0, 0),
            container_entity_unique_id: -1,
        };
        inventory.apply_open(&open);
        inventory
            .apply_set_data(&ContainerSetData {
                window_id: 3,
                property: 1,
                value: 8,
            })
            .unwrap();
        inventory.apply_open(&open);
        assert!(inventory.window(3).unwrap().properties.is_empty());
        assert_eq!(
            inventory.window(0).unwrap().slots.len(),
            MAIN_INVENTORY_SLOTS
        );
    }

    #[test]
    fn shapeless_wildcards_consume_only_unreserved_items() {
        let mut book = CraftingBook::default();
        book.insert(CraftRecipe {
            network_id: 4,
            ingredients: vec![(5, 0x7fff), (5, 1)],
            output: (8, 0, 1),
            grid: None,
        });
        assert!(book.match_shapeless(&[(5, 1), (5, 2)]).is_some());
        assert!(book.match_shapeless(&[(5, 2), (5, 2)]).is_none());
    }

    #[test]
    fn shaped_metadata_wildcard_still_checks_item_identity() {
        let mut book = CraftingBook::default();
        book.insert(CraftRecipe {
            network_id: 3,
            ingredients: vec![(5, 0x7fff)],
            output: (8, 0, 1),
            grid: Some((1, 1)),
        });
        assert!(book.match_shaped(1, &[(5, 4)]).is_some());
        assert!(book.match_shaped(1, &[(4, 4)]).is_none());
    }

    #[test]
    fn chat_log_bounded_and_titles_toasts_applied() {
        let mut hud = GameplayState::default();
        hud.on_text(&text_packet(TextType::Chat, "Alice", "hello"));
        hud.on_text(&text_packet(TextType::System, "", "server message"));
        assert_eq!(hud.chat.lines().len(), 2);
        assert_eq!(hud.chat.lines()[0].source, "Alice");
        assert!(!hud.chat.lines()[0].is_command);
        hud.on_set_title(&title(5, ""));
        assert_eq!(hud.title.fade_in_ticks, 10);
        hud.on_set_title(&title(2, "Welcome"));
        hud.on_set_title(&title(3, "Sub"));
        hud.on_set_title(&title(4, "Action"));
        assert_eq!(hud.title.title.as_deref(), Some("Welcome"));
        assert_eq!(hud.title.subtitle.as_deref(), Some("Sub"));
        assert_eq!(hud.title.actionbar.as_deref(), Some("Action"));
        hud.on_set_title(&title(0, ""));
        assert!(hud.title.title.is_none() && hud.title.subtitle.is_none());
        hud.on_set_title(&title(2, "X"));
        hud.on_set_title(&title(1, ""));
        assert!(hud.title.title.is_none());
        hud.on_toast(&ToastRequest {
            title: "T".into(),
            message: "C".into(),
        });
        assert_eq!(hud.toasts.toasts(), &[("T".to_string(), "C".to_string())]);
        for i in 0..(MAX_CHAT_MESSAGES + 5) {
            hud.on_text(&text_packet(TextType::System, "", &format!("m{i}")));
        }
        assert_eq!(hud.chat.lines().len(), MAX_CHAT_MESSAGES);
        assert_eq!(hud.chat.lines().last().unwrap().message, "m204");
        hud.on_command_output(&CommandOutput {
            origin: CommandOrigin {
                origin: command_origin::PLAYER,
                uuid: [0; 16],
                request_id: String::new(),
                player_unique_id: 0,
            },
            output_type: command_output_type::ALL_OUTPUT,
            success_count: 1,
            output_messages: vec![CommandOutputMessage {
                success: true,
                message: "teleported".into(),
                parameters: vec!["1".into()],
            }],
            data_set: String::new(),
        });
        let last = hud.chat.lines().last().unwrap();
        assert!(last.is_command);
        assert_eq!(last.message, "teleported 1");
    }

    #[test]
    fn translation_placeholders_are_substituted_not_appended() {
        let params = vec!["Steve".to_string(), "BOL".to_string()];
        assert_eq!(
            format_translation("Hello %1, welcome to %2", &params),
            "Hello Steve, welcome to BOL"
        );
        assert_eq!(
            format_translation("Total: %s (%s)", &["3".into(), "stacks".into()]),
            "Total: 3 (stacks)"
        );
        assert_eq!(format_translation("100%% ready", &[]), "100% ready");
        assert_eq!(
            format_translation("100%% ready", &["now".into()]),
            "100% ready now"
        );
        assert_eq!(format_translation("Hi %1 %3", &params), "Hi Steve %3");
        assert_eq!(format_translation("plain", &params), "plain Steve BOL");
        let mut hud = GameplayState::default();
        let mut packet = text_packet(TextType::Translation, "", "chat.type.text");
        packet.needs_translation = true;
        packet.parameters = params;
        hud.on_text(&packet);
        assert_eq!(hud.chat.lines()[0].message, "chat.type.text Steve BOL");
        packet.message = "%1 > %2".into();
        hud.on_text(&packet);
        assert_eq!(hud.chat.lines()[1].message, "Steve > BOL");
    }

    #[test]
    fn forms_classify_validate_and_build_responses() {
        let mut forms = FormQueue::default();
        let modal = ModalFormRequest {
            form_id: 1,
            form_data: r#"{"type":"modal","title":"T","button1":"Yes","button2":"No"}"#.into(),
        };
        assert_eq!(forms.apply_request(&modal).kind, FormKind::Modal);
        let response = forms.respond(1, FormResponse::Modal(true)).unwrap();
        assert_eq!(response.response_data.as_deref(), Some("true"));
        assert!(response.cancel_reason.is_none());

        let menu = ModalFormRequest {
            form_id: 2,
            form_data: r#"{"type":"form","buttons":[{"text":"A"},{"text":"B"}]}"#.into(),
        };
        assert_eq!(
            forms.apply_request(&menu).kind,
            FormKind::Menu { button_count: 2 }
        );
        assert!(forms.respond(2, FormResponse::Menu(2)).is_err());
        assert!(forms.respond(2, FormResponse::Modal(true)).is_err());
        let response = forms.respond(2, FormResponse::Menu(1)).unwrap();
        assert_eq!(response.response_data.as_deref(), Some("1"));

        let custom = ModalFormRequest {
            form_id: 3,
            form_data: r#"{"type":"custom_form","content":[{"type":"input"}]}"#.into(),
        };
        assert_eq!(
            forms.apply_request(&custom).kind,
            FormKind::Custom { element_count: 1 }
        );
        assert!(forms.respond(3, FormResponse::Custom(vec![])).is_err());
        let response = forms
            .respond(3, FormResponse::Custom(vec![serde_json::json!("name")]))
            .unwrap();
        assert_eq!(response.response_data.as_deref(), Some("[\"name\"]"));
        forms.apply_request(&modal);
        let cancel = forms.respond(1, FormResponse::Cancel(0)).unwrap();
        assert!(cancel.response_data.is_none());
        assert_eq!(cancel.cancel_reason, Some(0));
        assert!(forms.respond(99, FormResponse::Cancel(0)).is_err());

        // Cancel is valid even for an unknown/unparseable form kind, and the
        // reason must be one of the two wire values.
        let unknown = ModalFormRequest {
            form_id: 4,
            form_data: "{bad".into(),
        };
        assert_eq!(forms.apply_request(&unknown).kind, FormKind::Unknown);
        assert!(forms.respond(4, FormResponse::Cancel(2)).is_err());
        let cancel = forms.respond(4, FormResponse::Cancel(1)).unwrap();
        assert_eq!(cancel.cancel_reason, Some(1));
        assert!(forms.pending().is_empty());

        // Missing required element arrays classify as Unknown.
        assert_eq!(
            classify_form_json(r#"{"type":"modal","button1":"Yes"}"#),
            FormKind::Unknown
        );
        assert_eq!(
            classify_form_json(r#"{"type":"form","buttons":"oops"}"#),
            FormKind::Unknown
        );
        assert_eq!(
            classify_form_json(r#"{"type":"custom_form"}"#),
            FormKind::Unknown
        );
        assert_eq!(classify_form_json("{bad"), FormKind::Unknown);

        // Re-requesting the same form ID replaces the pending entry.
        forms.apply_request(&modal);
        forms.apply_request(&menu);
        assert_eq!(forms.pending().len(), 2);
        assert_eq!(forms.pending()[1].form_id, 2);
        forms.apply_request(&ModalFormRequest {
            form_id: 2,
            form_data: r#"{"type":"modal","button1":"A","button2":"B"}"#.into(),
        });
        assert_eq!(forms.pending().len(), 2);
        assert_eq!(forms.pending()[1].form_id, 2);
        assert_eq!(forms.pending()[1].kind, FormKind::Modal);
    }

    #[test]
    fn inventory_content_slot_data_open_close_and_responses() {
        let mut state = GameplayState::default();
        let content = InventoryContent {
            window_id: WINDOW_ID_INVENTORY,
            items: vec![
                ItemStackWrapper::new(1, item(10, 4)),
                ItemStackWrapper::new(0, ItemStack::null()),
            ],
            container_name: FullContainerName::new(ContainerUiId::INVENTORY),
            storage: ItemStackWrapper::new(0, ItemStack::null()),
        };
        state.on_inventory_content(&content).unwrap();
        assert_eq!(state.inventory.slot(0, 0).unwrap().count, 4);
        assert_eq!(state.inventory.held_item(), content.items[0]);
        assert!(state.inventory.slot(0, 1).is_none());

        let slot = InventorySlot {
            window_id: WINDOW_ID_INVENTORY,
            inventory_slot: 1,
            container_name: FullContainerName::new(ContainerUiId::INVENTORY),
            storage: ItemStackWrapper::new(0, ItemStack::null()),
            item: ItemStackWrapper::new(2, item(11, 9)),
        };
        state.on_inventory_slot(&slot).unwrap();
        assert_eq!(state.inventory.slot(0, 1).unwrap().id, 11);
        let mut selection = state.clone();
        selection.set_inventory_hotbar_slot(1);
        assert_eq!(selection.inventory.held_item(), slot.item);
        selection
            .on_inventory_slot(&InventorySlot {
                item: ItemStackWrapper::new(0, ItemStack::null()),
                ..slot.clone()
            })
            .unwrap();
        assert_eq!(
            selection.inventory.held_item(),
            ItemStackWrapper::new(0, ItemStack::null())
        );

        state.on_container_open(&ContainerOpen {
            window_id: 3,
            container_type: 0,
            container_position: UBlockPos::new(1, 64, 2),
            container_entity_unique_id: -1,
        });
        state
            .on_container_set_data(&ContainerSetData {
                window_id: 3,
                property: 1,
                value: 200,
            })
            .unwrap();
        assert_eq!(
            state.inventory.window(3).unwrap().properties.get(&1),
            Some(&200)
        );
        state.on_container_close(&ContainerClose {
            window_id: 3,
            container_type: 0,
            server_side: false,
        });
        assert!(state.inventory.window(3).is_none());
        state.on_container_close(&ContainerClose {
            window_id: 0,
            container_type: 0,
            server_side: false,
        });
        assert!(state.inventory.window(0).is_some());

        let too_slot = InventorySlot {
            inventory_slot: MAX_WINDOW_SLOTS as u32,
            ..slot
        };
        assert!(state.on_inventory_slot(&too_slot).is_err());

        let packet = ItemStackResponsePacket {
            responses: vec![ItemStackResponse {
                result: ITEM_STACK_RESPONSE_OK,
                request_id: 5,
                containers: Vec::new(),
            }],
        };
        assert_eq!(state.on_stack_response(&packet), vec![(5, true)]);
        assert_eq!(state.inventory.hotbar_slot(), 0);
        state.set_inventory_hotbar_slot(42);
        assert_eq!(state.inventory.hotbar_slot(), 8);
    }

    #[test]
    fn crafting_matches_recipes_and_builds_requests() {
        let mut book = CraftingBook::default();
        let shaped = CraftRecipe {
            network_id: 7,
            ingredients: vec![(5, 0), (5, 0), (5, 0), (5, 0)],
            output: (10, 0, 1),
            grid: Some((2, 2)),
        };
        let shapeless = CraftRecipe {
            network_id: 8,
            ingredients: vec![(1, 0), (2, 0)],
            output: (20, 0, 2),
            grid: None,
        };
        book.insert(shaped.clone());
        book.insert(shapeless.clone());
        book.insert(shaped.clone());
        assert_eq!(book.recipes().len(), 2);
        assert_eq!(
            book.match_shaped(2, &[(5, 0), (5, 0), (5, 0), (5, 0)]),
            Some(&shaped)
        );
        assert!(
            book.match_shaped(1, &[(5, 0), (5, 0), (5, 0), (5, 0)])
                .is_none()
        );
        assert_eq!(book.match_shapeless(&[(2, 0), (1, 0)]), Some(&shapeless));
        assert!(book.match_shapeless(&[(1, 0)]).is_none());
        let packet = book.craft_request(8, -3).unwrap();
        assert_eq!(packet.requests[0].request_id, -3);
        assert_eq!(
            packet.requests[0].actions,
            vec![ItemStackRequestAction::CraftRecipe {
                recipe_id: 8,
                repetitions: 1,
            }]
        );
        assert!(book.craft_request(99, -1).is_err());
        for invalid in [0, 1, -2, i32::MIN] {
            assert!(book.craft_request(8, invalid).is_err());
        }
        let encoded = packet.encode().unwrap();
        assert_eq!(ItemStackRequestPacket::decode(&encoded).unwrap(), packet);
    }

    #[test]
    fn crafting_data_flattens_shaped_rows_and_handles_descriptors() {
        let mut state = GameplayState::default();
        let shaped = RecipeWithTypeId::Shaped(ShapedRecipe {
            type_id: bol_protocol::RECIPE_ENTRY_SHAPED,
            recipe_id: b"1".to_vec(),
            width: 2,
            height: 2,
            input: vec![
                vec![ingredient(5, -1), ingredient(6, 0)],
                vec![ingredient(6, 0), ingredient(5, -1)],
            ],
            output: vec![ItemStack {
                id: 9,
                count: 2,
                meta: 3,
                block_runtime_id: 0,
                raw_extra_data: Vec::new(),
            }],
            uuid: Uuid::NIL,
            block: "crafting_table".into(),
            priority: 0,
            symmetric: true,
            unlocking_requirement: RecipeUnlockingRequirement::none(),
            recipe_net_id: 11,
        });
        let shapeless = RecipeWithTypeId::Shapeless(ShapelessRecipe {
            type_id: bol_protocol::RECIPE_ENTRY_SHAPELESS,
            recipe_id: b"2".to_vec(),
            input: vec![ingredient(1, 0), ingredient(2, 0)],
            output: vec![item(20, 4)],
            uuid: Uuid::NIL,
            block: "crafting_table".into(),
            priority: 0,
            unlocking_requirement: RecipeUnlockingRequirement::none(),
            recipe_net_id: 12,
        });
        let skipped = RecipeWithTypeId::Shapeless(ShapelessRecipe {
            type_id: bol_protocol::RECIPE_ENTRY_SHAPELESS,
            recipe_id: b"3".to_vec(),
            input: vec![
                RecipeIngredient {
                    descriptor: Some(ItemDescriptor::Tag("minecraft:planks".into())),
                    count: 1,
                },
                ingredient(2, 0),
            ],
            output: vec![item(21, 1)],
            uuid: Uuid::NIL,
            block: "crafting_table".into(),
            priority: 0,
            unlocking_requirement: RecipeUnlockingRequirement::none(),
            recipe_net_id: 13,
        });
        state.on_crafting_data(&CraftingData {
            recipes_with_type_ids: vec![shaped.clone(), shapeless, skipped],
            clean_recipes: true,
            ..CraftingData::default()
        });
        assert_eq!(state.crafting.recipes().len(), 2);
        let RecipeWithTypeId::Shaped(mut sparse) = shaped else {
            unreachable!()
        };
        sparse.input[0][1] = RecipeIngredient {
            descriptor: None,
            count: 0,
        };
        let mut other = GameplayState::default();
        other.on_crafting_data(&CraftingData {
            recipes_with_type_ids: vec![RecipeWithTypeId::Shaped(sparse)],
            ..Default::default()
        });
        assert!(
            other
                .crafting
                .match_shaped(2, &[(5, -1), (0, 0), (6, 0), (5, -1)])
                .is_some()
        );
        let flattened = state
            .crafting
            .match_shaped(2, &[(5, -1), (6, 0), (6, 0), (5, -1)])
            .expect("flattened shaped recipe");
        assert_eq!(flattened.output, (9, 3, 2));
        assert!(state.crafting.match_shapeless(&[(2, 0), (1, 0)]).is_some());
        assert!(state.crafting.match_shapeless(&[(1, 0), (2, 0)]).is_some());
        assert!(state.crafting.recipes().iter().all(|r| r.network_id != 13));

        // clean_recipes = false keeps existing recipes and adds new ones.
        let extra = RecipeWithTypeId::Shapeless(ShapelessRecipe {
            type_id: bol_protocol::RECIPE_ENTRY_SHAPELESS,
            recipe_id: b"4".to_vec(),
            input: vec![ingredient(7, 0)],
            output: vec![item(22, 1)],
            uuid: Uuid::NIL,
            block: "crafting_table".into(),
            priority: 0,
            unlocking_requirement: RecipeUnlockingRequirement::none(),
            recipe_net_id: 14,
        });
        state.on_crafting_data(&CraftingData {
            recipes_with_type_ids: vec![extra.clone()],
            clean_recipes: false,
            ..CraftingData::default()
        });
        assert_eq!(state.crafting.recipes().len(), 3);
        let RecipeWithTypeId::Shapeless(mut invalid) = extra else {
            unreachable!()
        };
        invalid.input[0].count = 2;
        state.on_crafting_data(&CraftingData {
            recipes_with_type_ids: vec![RecipeWithTypeId::Shapeless(invalid)],
            clean_recipes: true,
            ..Default::default()
        });
        assert!(state.crafting.recipes().is_empty());
        assert!(recipe_output(&item(3, 0)).is_none());
    }

    #[test]
    fn chat_input_routes_chat_and_commands() {
        let uuid = [3u8; 16];
        let ChatInput::Chat(chat) =
            parse_chat_input("BolPlayer", "  hello world ", uuid, "r").unwrap()
        else {
            panic!("expected chat");
        };
        assert_eq!(chat.text_type, TextType::Chat);
        assert_eq!(chat.source_name, "BolPlayer");
        assert_eq!(chat.message, "hello world");
        let encoded = chat.encode().unwrap();
        assert_eq!(TextPacket::decode(&encoded).unwrap(), chat);

        let ChatInput::Command(command) =
            parse_chat_input("BolPlayer", "/tp 1 2 3", uuid, "req-1").unwrap()
        else {
            panic!("expected command");
        };
        assert_eq!(command.command_line, "tp 1 2 3");
        assert_eq!(command.origin.origin, command_origin::PLAYER);
        assert_eq!(command.origin.uuid, uuid);
        assert_eq!(command.origin.request_id, "req-1");
        let encoded = command.encode().unwrap();
        assert_eq!(CommandRequest::decode(&encoded).unwrap(), command);
        assert!(parse_chat_input("P", "   ", uuid, "r").is_err());
        assert!(parse_chat_input("P", "/", uuid, "r").is_err());
    }

    #[test]
    fn block_break_start_aborts_previous_target() {
        let mut state = BlockBreakState::default();
        let first = UBlockPos::new(1, 2, 3);
        let second = UBlockPos::new(4, 5, 6);
        assert!(state.start(first, 1, 7).is_none());
        assert_eq!(state.target, Some(first));
        assert!(state.held);
        assert_eq!(state.start(second, 2, 8), Some((first, 1)));
        assert_eq!(state.target, Some(second));
        assert_eq!(state.face, 2);
        assert_eq!(state.original_runtime_id, 8);
    }

    #[test]
    fn block_break_stop_clears_target() {
        let mut state = BlockBreakState::default();
        let target = UBlockPos::new(1, 2, 3);
        state.start(target, 4, 9);
        assert_eq!(state.stop(), Some((target, 4)));
        assert!(state.target.is_none());
        assert!(!state.held);
        assert!(state.stop().is_none());
    }

    #[test]
    fn block_break_continue_is_tick_based() {
        let mut state = BlockBreakState::default();
        let target = UBlockPos::new(1, 2, 3);
        state.start(target, 4, 9);
        assert_eq!(state.continue_if_due(1), Some((target, 4)));
        assert_eq!(state.progress_ticks, 1);
        // Same tick or fewer than BREAK_CONTINUE_INTERVAL_TICKS later: no send.
        assert!(state.continue_if_due(1).is_none());
        assert!(state.continue_if_due(4).is_none());
        assert_eq!(state.progress_ticks, 1);
        assert_eq!(state.continue_if_due(5), Some((target, 4)));
        assert_eq!(state.progress_ticks, 2);
        state.stop();
        assert!(state.continue_if_due(50).is_none());
    }

    #[test]
    fn block_break_reconciles_server_updates() {
        let mut state = BlockBreakState::default();
        let target = UBlockPos::new(1, 2, 3);
        state.start(target, 4, 9);
        assert_eq!(
            state.reconcile(UBlockPos::new(9, 9, 9), 0, true),
            BlockBreakReconciliation::Unrelated
        );
        assert_eq!(
            state.reconcile(target, 0, true),
            BlockBreakReconciliation::Broken
        );
        assert!(state.target.is_none());
        assert!(!state.held);

        state.start(target, 4, 9);
        assert_eq!(
            state.reconcile(target, 9, false),
            BlockBreakReconciliation::Unchanged
        );
        assert_eq!(state.target, Some(target));

        state.start(target, 4, 9);
        assert_eq!(
            state.reconcile(target, 10, false),
            BlockBreakReconciliation::Changed
        );
        assert!(state.target.is_none());
    }
}
