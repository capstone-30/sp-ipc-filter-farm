//! Wire protocol constants, 48-byte message header, and FNV-1a 32-bit checksum.

pub const IPC_MAGIC: u32 = 0x4950_4331; // "IPC1"
pub const MAX_PAYLOAD: usize = 12 << 20; // 12 MiB = 2048 * 2048 * 3
pub const APP_SLOTS: u32 = 4;
pub const BASIC_SLOTS: u32 = 8;
pub const MAX_SLOTS: usize = 8;

pub const MSG_REQ: u32 = 1;
pub const MSG_RESP: u32 = 2;
pub const MSG_ERR: u32 = 3;
pub const MSG_BYE: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Filter {
    Gray = 0,
    Blur = 1,
    Edge = 2,
}

impl Filter {
    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Gray),
            1 => Some(Self::Blur),
            2 => Some(Self::Edge),
            _ => None,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "gray" => Some(Self::Gray),
            "blur" => Some(Self::Blur),
            "edge" => Some(Self::Edge),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct MsgHdr {
    pub magic: u32,
    pub msg_type: u32,
    pub client_id: u32,
    pub seq: u32,
    pub filter: u32,
    pub width: u32,
    pub height: u32,
    pub channels: u32,
    pub payload_len: u32,
    pub checksum: u32,
    pub t_send_ns: u64,
}

pub const MSG_HDR_SIZE: usize = 48;
const _: () = assert!(size_of::<MsgHdr>() == MSG_HDR_SIZE);
const _: () = assert!(align_of::<MsgHdr>() == 8);

impl MsgHdr {
    pub fn to_bytes(self) -> [u8; MSG_HDR_SIZE] {
        let mut out = [0u8; MSG_HDR_SIZE];
        out[0..4].copy_from_slice(&self.magic.to_ne_bytes());
        out[4..8].copy_from_slice(&self.msg_type.to_ne_bytes());
        out[8..12].copy_from_slice(&self.client_id.to_ne_bytes());
        out[12..16].copy_from_slice(&self.seq.to_ne_bytes());
        out[16..20].copy_from_slice(&self.filter.to_ne_bytes());
        out[20..24].copy_from_slice(&self.width.to_ne_bytes());
        out[24..28].copy_from_slice(&self.height.to_ne_bytes());
        out[28..32].copy_from_slice(&self.channels.to_ne_bytes());
        out[32..36].copy_from_slice(&self.payload_len.to_ne_bytes());
        out[36..40].copy_from_slice(&self.checksum.to_ne_bytes());
        out[40..48].copy_from_slice(&self.t_send_ns.to_ne_bytes());
        out
    }

    pub fn from_bytes(raw: &[u8; MSG_HDR_SIZE]) -> Self {
        let u32_at = |o: usize| u32::from_ne_bytes(raw[o..o + 4].try_into().unwrap());
        Self {
            magic: u32_at(0),
            msg_type: u32_at(4),
            client_id: u32_at(8),
            seq: u32_at(12),
            filter: u32_at(16),
            width: u32_at(20),
            height: u32_at(24),
            channels: u32_at(28),
            payload_len: u32_at(32),
            checksum: u32_at(36),
            t_send_ns: u64::from_ne_bytes(raw[40..48].try_into().unwrap()),
        }
    }
}

pub fn fnv1a32(data: &[u8]) -> u32 {
    let mut h = 2_166_136_261u32;
    for &b in data {
        h ^= u32::from(b);
        h = h.wrapping_mul(16_777_619);
    }
    h
}
