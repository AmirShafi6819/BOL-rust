//! Verified Bedrock Edition `1.21.50` / `1.21.51` (protocol `766`) player, chat,
//! container, title, modal form, and toast packet codecs.
//!
//! Pinned against `Sandertv/gophertunnel@e181313e71` and
//! `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50`.

use crate::world_events::{
    UBlockPos, ensure_eof, read_expected_header, read_finite_f32_le, read_vec3, write_header,
    write_vec3,
};
use crate::{ProtocolError, Result};

/// `Text` packet ID (`0x09` / `9`).
pub const TEXT_ID: u16 = 0x09;
/// `MovePlayer` packet ID (`0x13` / `19`).
pub const MOVE_PLAYER_ID: u16 = 0x13;
/// `PlayerAction` packet ID (`0x24` / `36`).
pub const PLAYER_ACTION_ID: u16 = 0x24;
/// `ContainerOpen` packet ID (`0x2E` / `46`).
pub const CONTAINER_OPEN_ID: u16 = 0x2E;
/// `ContainerClose` packet ID (`0x2F` / `47`).
pub const CONTAINER_CLOSE_ID: u16 = 0x2F;
/// `SetTitle` packet ID (`0x58` / `88`).
pub const SET_TITLE_ID: u16 = 0x58;
/// `ModalFormRequest` packet ID (`0x64` / `100`).
pub const MODAL_FORM_REQUEST_ID: u16 = 0x64;
/// `ModalFormResponse` packet ID (`0x65` / `101`).
pub const MODAL_FORM_RESPONSE_ID: u16 = 0x65;
/// `ToastRequest` packet ID (`0xBA` / `186`).
pub const TOAST_REQUEST_ID: u16 = 0xBA;

const MAX_TEXT_BYTES: usize = 32_768;
const MAX_TEXT_PARAMS: usize = 64;
const MAX_META_STRING_BYTES: usize = 1024;
const MAX_FORM_JSON_BYTES: usize = 1_048_576;

/// `Text` packet message type (`0x09`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TextType {
    /// Raw text (`0`).
    Raw = 0,
    /// Player chat (`1`, carries `source_name`).
    Chat = 1,
    /// Translation key + parameters (`2`).
    Translation = 2,
    /// Popup text + parameters (`3`).
    Popup = 3,
    /// Jukebox popup text + parameters (`4`).
    JukeboxPopup = 4,
    /// Tip text (`5`).
    Tip = 5,
    /// System message (`6`).
    System = 6,
    /// Whisper message (`7`, carries `source_name`).
    Whisper = 7,
    /// Announcement message (`8`, carries `source_name`).
    Announcement = 8,
    /// JSON object whisper (`9`).
    ObjectWhisper = 9,
    /// JSON object message (`10`).
    Object = 10,
    /// JSON object announcement (`11`).
    ObjectAnnouncement = 11,
}

impl TryFrom<u8> for TextType {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self> {
        match value {
            0 => Ok(Self::Raw),
            1 => Ok(Self::Chat),
            2 => Ok(Self::Translation),
            3 => Ok(Self::Popup),
            4 => Ok(Self::JukeboxPopup),
            5 => Ok(Self::Tip),
            6 => Ok(Self::System),
            7 => Ok(Self::Whisper),
            8 => Ok(Self::Announcement),
            9 => Ok(Self::ObjectWhisper),
            10 => Ok(Self::Object),
            11 => Ok(Self::ObjectAnnouncement),
            other => Err(ProtocolError::UnknownTextType(other)),
        }
    }
}

/// `Text` (`0x09`, Both C->S & S->C, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPacket {
    /// Message category controlling conditional wire fields.
    pub text_type: TextType,
    /// Whether the client should translate `message`.
    pub needs_translation: bool,
    /// Sender name (only serialized for `Chat`, `Whisper`, `Announcement`).
    pub source_name: String,
    /// Primary text or translation key.
    pub message: String,
    /// Translation parameters (only serialized for `Translation`, `Popup`, `JukeboxPopup`).
    pub parameters: Vec<String>,
    /// Sender Xbox User ID.
    pub xuid: String,
    /// Platform chat ID.
    pub platform_chat_id: String,
    /// Profanity-filtered message variant.
    pub filtered_message: String,
}

impl TextPacket {
    /// Encodes this packet.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.message.len() > MAX_TEXT_BYTES
            || self.source_name.len() > MAX_META_STRING_BYTES
            || self.xuid.len() > MAX_META_STRING_BYTES
            || self.platform_chat_id.len() > MAX_META_STRING_BYTES
            || self.filtered_message.len() > MAX_TEXT_BYTES
            || self.parameters.len() > MAX_TEXT_PARAMS
        {
            return Err(ProtocolError::InvalidPacketPayload(
                "Text packet field exceeded size limit",
            ));
        }
        let mut w = write_header(TEXT_ID);
        w.write_u8(self.text_type as u8);
        w.write_bool(self.needs_translation);
        match self.text_type {
            TextType::Chat | TextType::Whisper | TextType::Announcement => {
                w.write_string_var(&self.source_name);
                w.write_string_var(&self.message);
            }
            TextType::Raw
            | TextType::Tip
            | TextType::System
            | TextType::ObjectWhisper
            | TextType::Object
            | TextType::ObjectAnnouncement => {
                w.write_string_var(&self.message);
            }
            TextType::Translation | TextType::Popup | TextType::JukeboxPopup => {
                w.write_string_var(&self.message);
                w.write_var_u32(self.parameters.len() as u32);
                for p in &self.parameters {
                    if p.len() > MAX_TEXT_BYTES {
                        return Err(ProtocolError::InvalidPacketPayload(
                            "Text parameter exceeded size limit",
                        ));
                    }
                    w.write_string_var(p);
                }
            }
        }
        w.write_string_var(&self.xuid);
        w.write_string_var(&self.platform_chat_id);
        w.write_string_var(&self.filtered_message);
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, TEXT_ID)?;
        let text_type = TextType::try_from(r.read_u8()?)?;
        let needs_translation = r.read_bool()?;
        let mut source_name = String::new();
        let mut parameters = Vec::new();
        let message = match text_type {
            TextType::Chat | TextType::Whisper | TextType::Announcement => {
                source_name = r.read_string_var(MAX_META_STRING_BYTES)?.to_owned();
                r.read_string_var(MAX_TEXT_BYTES)?.to_owned()
            }
            TextType::Raw
            | TextType::Tip
            | TextType::System
            | TextType::ObjectWhisper
            | TextType::Object
            | TextType::ObjectAnnouncement => r.read_string_var(MAX_TEXT_BYTES)?.to_owned(),
            TextType::Translation | TextType::Popup | TextType::JukeboxPopup => {
                let msg = r.read_string_var(MAX_TEXT_BYTES)?.to_owned();
                let count = r.read_var_u32()? as usize;
                if count > MAX_TEXT_PARAMS {
                    return Err(ProtocolError::InvalidPacketPayload(
                        "Text parameter count exceeded limit",
                    ));
                }
                parameters.reserve(count.min(8));
                for _ in 0..count {
                    parameters.push(r.read_string_var(MAX_TEXT_BYTES)?.to_owned());
                }
                msg
            }
        };
        let xuid = r.read_string_var(MAX_META_STRING_BYTES)?.to_owned();
        let platform_chat_id = r.read_string_var(MAX_META_STRING_BYTES)?.to_owned();
        let filtered_message = r.read_string_var(MAX_TEXT_BYTES)?.to_owned();
        ensure_eof(&r)?;
        Ok(Self {
            text_type,
            needs_translation,
            source_name,
            message,
            parameters,
            xuid,
            platform_chat_id,
            filtered_message,
        })
    }
}

/// `MovePlayer` movement mode (`0x13`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MovePlayerMode {
    /// Normal movement (`0`).
    Normal = 0,
    /// Reset position (`1`).
    Reset = 1,
    /// Teleport (`2`, carries `teleport_cause` and `teleport_source_entity_type`).
    Teleport = 2,
    /// Rotation-only update (`3`).
    Rotation = 3,
}

impl TryFrom<u8> for MovePlayerMode {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self> {
        match value {
            0 => Ok(Self::Normal),
            1 => Ok(Self::Reset),
            2 => Ok(Self::Teleport),
            3 => Ok(Self::Rotation),
            other => Err(ProtocolError::UnknownMoveMode(other)),
        }
    }
}

/// `MovePlayer` (`0x13`, Both C->S & S->C, protocol `766`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovePlayer {
    /// Player entity runtime ID (`VarUInt64`).
    pub entity_runtime_id: u64,
    /// Player position (`Vec3` in `f32 LE`).
    pub position: [f32; 3],
    /// Pitch in degrees (`f32 LE`).
    pub pitch: f32,
    /// Yaw in degrees (`f32 LE`).
    pub yaw: f32,
    /// Head yaw in degrees (`f32 LE`).
    pub head_yaw: f32,
    /// Movement mode.
    pub mode: MovePlayerMode,
    /// Whether the player is on the ground.
    pub on_ground: bool,
    /// Ridden entity runtime ID (`0` if not riding).
    pub ridden_entity_runtime_id: u64,
    /// Teleport cause (`i32 LE`, present iff `mode == MovePlayerMode::Teleport`).
    pub teleport_cause: i32,
    /// Teleport source entity type (`i32 LE`, present iff `mode == MovePlayerMode::Teleport`).
    pub teleport_source_entity_type: i32,
    /// Movement tick (`VarUInt64`).
    pub tick: u64,
}

impl MovePlayer {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(MOVE_PLAYER_ID);
        w.write_var_u64(self.entity_runtime_id);
        write_vec3(&mut w, self.position);
        w.write_f32_le(self.pitch);
        w.write_f32_le(self.yaw);
        w.write_f32_le(self.head_yaw);
        w.write_u8(self.mode as u8);
        w.write_bool(self.on_ground);
        w.write_var_u64(self.ridden_entity_runtime_id);
        if self.mode == MovePlayerMode::Teleport {
            w.write_i32_le(self.teleport_cause);
            w.write_i32_le(self.teleport_source_entity_type);
        }
        w.write_var_u64(self.tick);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, MOVE_PLAYER_ID)?;
        let entity_runtime_id = r.read_var_u64()?;
        let position = read_vec3(&mut r)?;
        let pitch = read_finite_f32_le(&mut r)?;
        let yaw = read_finite_f32_le(&mut r)?;
        let head_yaw = read_finite_f32_le(&mut r)?;
        let mode = MovePlayerMode::try_from(r.read_u8()?)?;
        let on_ground = r.read_bool()?;
        let ridden_entity_runtime_id = r.read_var_u64()?;
        let (teleport_cause, teleport_source_entity_type) = if mode == MovePlayerMode::Teleport {
            (r.read_i32_le()?, r.read_i32_le()?)
        } else {
            (0, 0)
        };
        let tick = r.read_var_u64()?;
        ensure_eof(&r)?;
        Ok(Self {
            entity_runtime_id,
            position,
            pitch,
            yaw,
            head_yaw,
            mode,
            on_ground,
            ridden_entity_runtime_id,
            teleport_cause,
            teleport_source_entity_type,
            tick,
        })
    }
}

/// `PlayerAction` action type constants (`0x24`, v766).
pub mod player_action {
    /// Started breaking a block (`0`).
    pub const START_BREAK: i32 = 0;
    /// Aborted breaking a block (`1`).
    pub const ABORT_BREAK: i32 = 1;
    /// Stopped breaking a block (`2`).
    pub const STOP_BREAK: i32 = 2;
    /// Respawned (`7`).
    pub const RESPAWN: i32 = 7;
    /// Jumped (`8`).
    pub const JUMP: i32 = 8;
    /// Started sprinting (`9`).
    pub const START_SPRINT: i32 = 9;
    /// Stopped sprinting (`10`).
    pub const STOP_SPRINT: i32 = 10;
    /// Started sneaking (`11`).
    pub const START_SNEAK: i32 = 11;
    /// Stopped sneaking (`12`).
    pub const STOP_SNEAK: i32 = 12;
    /// Creative player destroyed block (`13`).
    pub const CREATIVE_PLAYER_DESTROY_BLOCK: i32 = 13;
    /// Dimension change acknowledged (`14`).
    pub const DIMENSION_CHANGE_ACK: i32 = 14;
    /// Block crack progress (`18`).
    pub const CRACK_BREAK: i32 = 18;
    /// Client predicted block destroy (`26`).
    pub const PREDICT_DESTROY_BLOCK: i32 = 26;
    /// Continued destroying block (`27`).
    pub const CONTINUE_DESTROY_BLOCK: i32 = 27;
    /// Handled server teleport (`30`).
    pub const HANDLED_TELEPORT: i32 = 30;
    /// Started using item (`37`).
    pub const START_USING_ITEM: i32 = 37;
}

/// `PlayerAction` (`0x24`, Both C->S & S->C, protocol `766`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerAction {
    /// Player entity runtime ID (`VarUInt64`).
    pub entity_runtime_id: u64,
    /// Action type (`VarInt32`; see [`player_action`]).
    pub action_type: i32,
    /// Primary block position (`UBlockPos`).
    pub block_position: UBlockPos,
    /// Result block position (`UBlockPos`).
    pub result_position: UBlockPos,
    /// Target block face (`VarInt32`).
    pub block_face: i32,
}

impl PlayerAction {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(PLAYER_ACTION_ID);
        w.write_var_u64(self.entity_runtime_id);
        w.write_var_i32(self.action_type);
        self.block_position.encode(&mut w);
        self.result_position.encode(&mut w);
        w.write_var_i32(self.block_face);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, PLAYER_ACTION_ID)?;
        let entity_runtime_id = r.read_var_u64()?;
        let action_type = r.read_var_i32()?;
        let block_position = UBlockPos::decode(&mut r)?;
        let result_position = UBlockPos::decode(&mut r)?;
        let block_face = r.read_var_i32()?;
        ensure_eof(&r)?;
        Ok(Self {
            entity_runtime_id,
            action_type,
            block_position,
            result_position,
            block_face,
        })
    }
}

/// `ContainerOpen` (`0x2E`, S->C, protocol `766`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainerOpen {
    /// Window ID (`u8`).
    pub window_id: u8,
    /// Container type (`u8`; `0xFF` Inventory, `0` Container, `1` Workbench, `2` Furnace, etc.).
    pub container_type: u8,
    /// Block position of the container.
    pub container_position: UBlockPos,
    /// Entity unique ID for entity containers (`-1` for block containers).
    pub container_entity_unique_id: i64,
}

impl ContainerOpen {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(CONTAINER_OPEN_ID);
        w.write_u8(self.window_id);
        w.write_u8(self.container_type);
        self.container_position.encode(&mut w);
        w.write_var_i64(self.container_entity_unique_id);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, CONTAINER_OPEN_ID)?;
        let window_id = r.read_u8()?;
        let container_type = r.read_u8()?;
        let container_position = UBlockPos::decode(&mut r)?;
        let container_entity_unique_id = r.read_var_i64()?;
        ensure_eof(&r)?;
        Ok(Self {
            window_id,
            container_type,
            container_position,
            container_entity_unique_id,
        })
    }
}

/// `ContainerClose` (`0x2F`, Both C->S & S->C, protocol `766`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainerClose {
    /// Window ID (`u8`).
    pub window_id: u8,
    /// Container type (`u8`; `0xF7` / `-9` = none when client-closing).
    pub container_type: u8,
    /// Whether the close was initiated server-side.
    pub server_side: bool,
}

impl ContainerClose {
    /// Encodes this packet.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = write_header(CONTAINER_CLOSE_ID);
        w.write_u8(self.window_id);
        w.write_u8(self.container_type);
        w.write_bool(self.server_side);
        w.into_bytes()
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, CONTAINER_CLOSE_ID)?;
        let window_id = r.read_u8()?;
        let container_type = r.read_u8()?;
        let server_side = r.read_bool()?;
        ensure_eof(&r)?;
        Ok(Self {
            window_id,
            container_type,
            server_side,
        })
    }
}

/// `SetTitle` (`0x58`, S->C, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetTitle {
    /// Action type (`0` Clear, `1` Reset, `2` SetTitle, `3` SetSubtitle, `4` ActionBar, `5` Durations, `6..=8` JSON).
    pub action_type: i32,
    /// Title text or JSON string.
    pub text: String,
    /// Fade-in duration in ticks.
    pub fade_in_duration: i32,
    /// Stay/remain duration in ticks.
    pub remain_duration: i32,
    /// Fade-out duration in ticks.
    pub fade_out_duration: i32,
    /// Sender Xbox User ID.
    pub xuid: String,
    /// Platform online ID.
    pub platform_online_id: String,
    /// Profanity-filtered message variant.
    pub filtered_message: String,
}

impl SetTitle {
    /// Encodes this packet.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.text.len() > MAX_TEXT_BYTES
            || self.xuid.len() > MAX_META_STRING_BYTES
            || self.platform_online_id.len() > MAX_META_STRING_BYTES
            || self.filtered_message.len() > MAX_TEXT_BYTES
        {
            return Err(ProtocolError::InvalidPacketPayload(
                "SetTitle field exceeded size limit",
            ));
        }
        let mut w = write_header(SET_TITLE_ID);
        w.write_var_i32(self.action_type);
        w.write_string_var(&self.text);
        w.write_var_i32(self.fade_in_duration);
        w.write_var_i32(self.remain_duration);
        w.write_var_i32(self.fade_out_duration);
        w.write_string_var(&self.xuid);
        w.write_string_var(&self.platform_online_id);
        w.write_string_var(&self.filtered_message);
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, SET_TITLE_ID)?;
        let action_type = r.read_var_i32()?;
        let text = r.read_string_var(MAX_TEXT_BYTES)?.to_owned();
        let fade_in_duration = r.read_var_i32()?;
        let remain_duration = r.read_var_i32()?;
        let fade_out_duration = r.read_var_i32()?;
        let xuid = r.read_string_var(MAX_META_STRING_BYTES)?.to_owned();
        let platform_online_id = r.read_string_var(MAX_META_STRING_BYTES)?.to_owned();
        let filtered_message = r.read_string_var(MAX_TEXT_BYTES)?.to_owned();
        ensure_eof(&r)?;
        Ok(Self {
            action_type,
            text,
            fade_in_duration,
            remain_duration,
            fade_out_duration,
            xuid,
            platform_online_id,
            filtered_message,
        })
    }
}

/// `ModalFormRequest` (`0x64`, S->C, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModalFormRequest {
    /// Server-assigned form ID (`VarUInt32`).
    pub form_id: u32,
    /// JSON payload defining the form UI.
    pub form_data: String,
}

impl ModalFormRequest {
    /// Encodes this packet.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.form_data.len() > MAX_FORM_JSON_BYTES {
            return Err(ProtocolError::InvalidPacketPayload(
                "ModalFormRequest form_data exceeded size limit",
            ));
        }
        let mut w = write_header(MODAL_FORM_REQUEST_ID);
        w.write_var_u32(self.form_id);
        w.write_string_var(&self.form_data);
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, MODAL_FORM_REQUEST_ID)?;
        let form_id = r.read_var_u32()?;
        let form_data = r.read_string_var(MAX_FORM_JSON_BYTES)?.to_owned();
        ensure_eof(&r)?;
        Ok(Self { form_id, form_data })
    }
}

/// `ModalFormResponse` (`0x65`, C->S, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModalFormResponse {
    /// Form ID matching [`ModalFormRequest::form_id`].
    pub form_id: u32,
    /// Optional JSON response data.
    pub response_data: Option<String>,
    /// Optional cancel reason (`0` = UserClosed, `1` = UserBusy).
    pub cancel_reason: Option<u8>,
}

impl ModalFormResponse {
    /// Encodes this packet.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if let Some(data) = &self.response_data
            && data.len() > MAX_FORM_JSON_BYTES
        {
            return Err(ProtocolError::InvalidPacketPayload(
                "ModalFormResponse response_data exceeded size limit",
            ));
        }
        let mut w = write_header(MODAL_FORM_RESPONSE_ID);
        w.write_var_u32(self.form_id);
        match &self.response_data {
            Some(data) => {
                w.write_bool(true);
                w.write_string_var(data);
            }
            None => w.write_bool(false),
        }
        match self.cancel_reason {
            Some(reason) => {
                w.write_bool(true);
                w.write_u8(reason);
            }
            None => w.write_bool(false),
        }
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, MODAL_FORM_RESPONSE_ID)?;
        let form_id = r.read_var_u32()?;
        let response_data = if r.read_bool()? {
            Some(r.read_string_var(MAX_FORM_JSON_BYTES)?.to_owned())
        } else {
            None
        };
        let cancel_reason = if r.read_bool()? {
            Some(r.read_u8()?)
        } else {
            None
        };
        ensure_eof(&r)?;
        Ok(Self {
            form_id,
            response_data,
            cancel_reason,
        })
    }
}

/// `ToastRequest` (`0xBA`, S->C, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastRequest {
    /// Notification title.
    pub title: String,
    /// Notification body text.
    pub message: String,
}

impl ToastRequest {
    /// Encodes this packet.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.title.len() > MAX_TEXT_BYTES || self.message.len() > MAX_TEXT_BYTES {
            return Err(ProtocolError::InvalidPacketPayload(
                "ToastRequest field exceeded size limit",
            ));
        }
        let mut w = write_header(TOAST_REQUEST_ID);
        w.write_string_var(&self.title);
        w.write_string_var(&self.message);
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, TOAST_REQUEST_ID)?;
        let title = r.read_string_var(MAX_TEXT_BYTES)?.to_owned();
        let message = r.read_string_var(MAX_TEXT_BYTES)?.to_owned();
        ensure_eof(&r)?;
        Ok(Self { title, message })
    }
}
