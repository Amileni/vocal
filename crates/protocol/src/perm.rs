//! Permission bits of `docs/spec/05-data-permissions.md`, shared by the server and the client.

/// See the channel and its members.
pub const VIEW_CHANNEL: u32 = 1 << 0;
/// Join the channel's voice.
pub const JOIN_VOICE: u32 = 1 << 1;
/// Talk in the channel.
pub const SPEAK: u32 = 1 << 2;
/// Post messages in the channel.
pub const SEND_MESSAGES: u32 = 1 << 3;
/// Attach files to messages.
pub const ATTACH_FILES: u32 = 1 << 4;
/// Edit or delete other people's messages.
pub const MANAGE_MESSAGES: u32 = 1 << 5;
/// Kick members out of voice or move them to another channel.
pub const KICK_MOVE: u32 = 1 << 6;
/// Ban members.
pub const BAN: u32 = 1 << 7;
/// Create, change and remove channels.
pub const MANAGE_CHANNELS: u32 = 1 << 8;
/// Invite, disable and change members.
pub const MANAGE_USERS: u32 = 1 << 9;
/// Create and change groups.
pub const MANAGE_GROUPS: u32 = 1 << 10;
/// Change the server settings.
pub const MANAGE_SERVER: u32 = 1 << 11;

/// Bits that channel overrides can change (0 to 5).
pub const CHANNEL_SCOPE: u32 = 0b11_1111;
/// Every defined bit.
pub const ALL: u32 = 0xFFF;
/// Bits that apply to the whole server and ignore channel overrides (6 to 11).
pub const GLOBAL_SCOPE: u32 = ALL & !CHANNEL_SCOPE;
