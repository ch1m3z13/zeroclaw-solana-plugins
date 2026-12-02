use crate::types::{Extension, MintInfo};

/// SPL Token mint account layout (82 bytes):
/// - mint_authority (36 bytes: 4-byte option tag + 32-byte pubkey)
/// - supply (8 bytes, little-endian)
/// - decimals (1 byte)
/// - is_initialized (1 byte, bool)
/// - freeze_authority (36 bytes: 4-byte option tag + 32-byte pubkey)
const MINT_SIZE: usize = 82;

/// Token-2022 pads every extended account out to `Account::LEN` (165) before
/// writing extension data, so that the one-byte `AccountType` discriminator
/// lands at a fixed offset whether the account is a mint or a token account.
/// The padding exists because a mint whose extensions happened to start with
/// bytes resembling `[type, len, ...]` would otherwise be indistinguishable
/// from a token account.
///
/// Layout of an extended mint (this is what `spl-token-2022`'s
/// `StateWithExtensions::unpack` expects):
///
/// ```text
/// [0..82]    Mint base
/// [82..165]  zero padding (83 bytes)  -- must be all zeroes
/// [165]      AccountType (1 = Mint)
/// [166..]    TLV extension entries
/// ```
///
/// A plain, non-extended mint is exactly [`MINT_SIZE`] bytes and has no TLV
/// region at all.
const BASE_ACCOUNT_LEN: usize = 165;
const ACCOUNT_TYPE_OFFSET: usize = 165;
const TLV_START: usize = 166;
/// `AccountType::Mint`
const ACCOUNT_TYPE_MINT: u8 = 1;

// Token-2022 `ExtensionType` discriminants. The enum is `#[repr(u16)]` with
// positional assignment and no explicit values, so these are fixed forever:
// inserting a variant upstream would be a breaking on-chain change.
const EXT_TRANSFER_FEE_CONFIG: u16 = 1;
const EXT_MINT_CLOSE_AUTHORITY: u16 = 3;
const EXT_DEFAULT_ACCOUNT_STATE: u16 = 6;
const EXT_NON_TRANSFERABLE: u16 = 9;
const EXT_INTEREST_BEARING_CONFIG: u16 = 10;
const EXT_PERMANENT_DELEGATE: u16 = 12;
const EXT_TRANSFER_HOOK: u16 = 14;

/// Decode a standard SPL Token mint account from raw bytes.
///
/// The base mint occupies bytes `0..82` for both the original Token program and
/// Token-2022; extension data lives beyond that and is read by
/// [`decode_extensions`].
pub fn decode_mint(data: &[u8], address: &str) -> Result<MintInfo, String> {
    if data.len() < MINT_SIZE {
        return Err(format!(
            "mint data too short: {} bytes, need {}",
            data.len(),
            MINT_SIZE
        ));
    }

    let mint_authority = decode_pubkey_option(&data[0..36]);
    let supply = u64::from_le_bytes(data[36..44].try_into().map_err(|_| "supply parse")?);
    let decimals = data[44];
    let is_initialized = data[45] != 0;
    let freeze_authority = decode_pubkey_option(&data[46..82]);

    Ok(MintInfo {
        address: address.to_string(),
        mint_authority,
        freeze_authority,
        supply,
        decimals,
        is_initialized,
    })
}

/// Decode Token-2022 extensions from the account data.
///
/// A plain mint (`data.len() <= 82`) has no extensions and yields an empty
/// vector. Anything longer must follow the extended-mint layout documented on
/// [`BASE_ACCOUNT_LEN`]; a buffer that does not is rejected with `Err` rather
/// than reported as "no extensions", because callers use this to decide
/// whether a token is safe to pay.
///
/// TLV format, starting at offset 166:
/// - type: u16 (little-endian)
/// - length: u16 (little-endian)
/// - value: [u8; length]
///
/// Recognised extension types whose payload is too short to decode are an
/// error: silently downgrading them to [`Extension::Unknown`] would drop the
/// very red flags the risk gate exists to raise. Unrecognised types are
/// reported as `Unknown` and ignored by the scorer, which is the correct
/// behaviour for extensions this crate does not model.
pub fn decode_extensions(data: &[u8]) -> Result<Vec<Extension>, String> {
    // A plain, non-extended mint: no TLV region to read.
    if data.len() <= MINT_SIZE {
        return Ok(vec![]);
    }

    // Anything longer is claimed to be an extended mint, so it must be complete.
    if data.len() < TLV_START {
        return Err(format!(
            "extended mint too short: {} bytes, need at least {}",
            data.len(),
            TLV_START
        ));
    }
    if data[ACCOUNT_TYPE_OFFSET] != ACCOUNT_TYPE_MINT {
        return Err(format!(
            "not a token-2022 mint: account type {}",
            data[ACCOUNT_TYPE_OFFSET]
        ));
    }
    if data[MINT_SIZE..ACCOUNT_TYPE_OFFSET].iter().any(|&b| b != 0) {
        return Err("non-zero padding between mint base and account type".into());
    }

    let mut extensions = Vec::new();
    let mut offset = TLV_START;

    while offset + 4 <= data.len() {
        let type_id = u16::from_le_bytes(
            data[offset..offset + 2]
                .try_into()
                .map_err(|_| "type parse")?,
        );
        let length = u16::from_le_bytes(
            data[offset + 2..offset + 4]
                .try_into()
                .map_err(|_| "length parse")?,
        );
        let end = offset + 4 + length as usize;

        if end > data.len() {
            // Declared length runs past the end of the account. Nothing can be
            // hidden beyond the end of the buffer, so stop here.
            break;
        }

        let value = &data[offset + 4..end];

        let ext = match type_id {
            EXT_TRANSFER_FEE_CONFIG => decode_transfer_fee(value)?,
            EXT_MINT_CLOSE_AUTHORITY => Extension::CloseAuthority {
                authority: decode_key32(value, type_id)?,
            },
            EXT_DEFAULT_ACCOUNT_STATE => {
                if value.is_empty() {
                    return Err(short_payload(type_id, 0, 1));
                }
                // AccountState: 0 = Uninitialized, 1 = Initialized, 2 = Frozen.
                let state = match value[0] {
                    0 => "uninitialized",
                    1 => "initialized",
                    2 => "frozen",
                    _ => "unknown",
                };
                Extension::DefaultAccountState {
                    state: state.to_string(),
                }
            }
            EXT_NON_TRANSFERABLE => Extension::NonTransferable,
            EXT_INTEREST_BEARING_CONFIG => decode_interest_bearing(value)?,
            EXT_PERMANENT_DELEGATE => Extension::PermanentDelegate {
                delegate: decode_key32(value, type_id)?,
            },
            EXT_TRANSFER_HOOK => decode_transfer_hook(value)?,
            _ => Extension::Unknown { type_id },
        };

        extensions.push(ext);
        offset = end;
    }

    Ok(extensions)
}

fn short_payload(type_id: u16, have: usize, need: usize) -> String {
    format!("extension type {type_id}: payload too short ({have} bytes, need {need})")
}

/// Read a 32-byte `OptionalNonZeroPubkey`-style field.
///
/// Token-2022 encodes "unset" as 32 zero bytes with no tag byte. The all-zero
/// key base58-encodes to `11111111111111111111111111111111`, which callers
/// must not mistake for a real authority.
fn decode_key32(value: &[u8], type_id: u16) -> Result<String, String> {
    if value.len() < 32 {
        return Err(short_payload(type_id, value.len(), 32));
    }
    Ok(crate::encoding::encode_base58(&value[..32]))
}

/// Decode a `TransferFeeConfig` value (108 bytes).
///
/// ```text
///   0..32   transfer_fee_config_authority (OptionalNonZeroPubkey)
///  32..64   withdraw_withheld_authority   (OptionalNonZeroPubkey)
///  64..72   withheld_amount               (u64 LE)
///  72..90   older_transfer_fee            (TransferFee, 18 bytes)
///  90..108  newer_transfer_fee            (TransferFee, 18 bytes)
/// ```
///
/// Each nested `TransferFee` is `epoch` (u64 LE) + `maximum_fee` (u64 LE) +
/// `transfer_fee_basis_points` (u16 LE). Which schedule applies depends on the
/// current epoch, which is not known at decode time, so the **higher** of the
/// two is reported: the risk question is "what is this mint capable of
/// charging", and reporting only one schedule could hide a worse one.
fn decode_transfer_fee(value: &[u8]) -> Result<Extension, String> {
    const FEE_CONFIG_LEN: usize = 108;
    const FEE_LEN: usize = 18;
    if value.len() < FEE_CONFIG_LEN {
        return Err(short_payload(
            EXT_TRANSFER_FEE_CONFIG,
            value.len(),
            FEE_CONFIG_LEN,
        ));
    }

    let older = read_transfer_fee(&value[72..72 + FEE_LEN]);
    let newer = read_transfer_fee(&value[90..90 + FEE_LEN]);

    let (fee_basis_points, max_fee) =
        if newer.0 > older.0 || (newer.0 == older.0 && newer.1 >= older.1) {
            newer
        } else {
            older
        };

    Ok(Extension::TransferFee {
        fee_basis_points,
        max_fee,
    })
}

/// Read one 18-byte `TransferFee` as `(transfer_fee_basis_points, maximum_fee)`.
fn read_transfer_fee(bytes: &[u8]) -> (u16, u64) {
    let maximum_fee = u64::from_le_bytes(bytes[8..16].try_into().expect("8 bytes"));
    let basis_points = u16::from_le_bytes(bytes[16..18].try_into().expect("2 bytes"));
    (basis_points, maximum_fee)
}

/// Decode an `InterestBearingConfig` value (52 bytes).
///
/// ```text
///   0..32   rate_authority              (OptionalNonZeroPubkey)
///  32..40   initialization_timestamp    (i64 LE)
///  40..42   pre_update_average_rate     (i16 LE)
///  42..50   last_update_timestamp       (i64 LE)
///  50..52   current_rate                (i16 LE, basis points)
/// ```
///
/// Every field is an alignment-independent pod type, so the struct carries no
/// padding and the total is exactly 52 bytes. `current_rate` is therefore at
/// offset 50, not immediately after `rate_authority`.
fn decode_interest_bearing(value: &[u8]) -> Result<Extension, String> {
    const INTEREST_BEARING_LEN: usize = 52;
    if value.len() < INTEREST_BEARING_LEN {
        return Err(short_payload(
            EXT_INTEREST_BEARING_CONFIG,
            value.len(),
            INTEREST_BEARING_LEN,
        ));
    }

    Ok(Extension::InterestBearing {
        rate_authority: crate::encoding::encode_base58(&value[..32]),
        rate: i16::from_le_bytes(value[50..52].try_into().expect("2 bytes")),
    })
}

/// Decode a `TransferHook` value (64 bytes).
///
/// ```text
///   0..32   authority   (OptionalNonZeroPubkey -- may rotate the hook)
///  32..64   program_id  (OptionalNonZeroPubkey -- the program invoked)
/// ```
///
/// `program_id` is the *second* field. An all-zero `program_id` means no hook
/// program is configured yet, which is reported as `None`: the authority can
/// still enable one later, so the caller must keep treating this as a finding.
fn decode_transfer_hook(value: &[u8]) -> Result<Extension, String> {
    const TRANSFER_HOOK_LEN: usize = 64;
    if value.len() < TRANSFER_HOOK_LEN {
        return Err(short_payload(
            EXT_TRANSFER_HOOK,
            value.len(),
            TRANSFER_HOOK_LEN,
        ));
    }

    let program = &value[32..64];
    let program_id = if program.iter().any(|&b| b != 0) {
        Some(crate::encoding::encode_base58(program))
    } else {
        None
    };

    Ok(Extension::TransferHook { program_id })
}

/// Decode a pubkey option (4-byte tag + 32-byte key).
/// Tag 0 = None, Tag 1 = Some(key).
fn decode_pubkey_option(data: &[u8]) -> Option<String> {
    if data.len() < 36 {
        return None;
    }
    let tag = u32::from_le_bytes(data[0..4].try_into().unwrap());
    if tag == 0 {
        None
    } else {
        Some(crate::encoding::encode_base58(&data[4..36]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_mint_data(
        mint_auth: Option<[u8; 32]>,
        supply: u64,
        decimals: u8,
        freeze_auth: Option<[u8; 32]>,
    ) -> Vec<u8> {
        let mut data = vec![0u8; MINT_SIZE];
        if let Some(key) = mint_auth {
            data[0..4].copy_from_slice(&[1, 0, 0, 0]); // Some tag
            data[4..36].copy_from_slice(&key);
        }
        data[36..44].copy_from_slice(&supply.to_le_bytes());
        data[44] = decimals;
        data[45] = 1; // is_initialized
        if let Some(key) = freeze_auth {
            data[46..50].copy_from_slice(&[1, 0, 0, 0]); // Some tag
            data[50..82].copy_from_slice(&key);
        }
        data
    }

    /// Build an extended mint exactly the way `spl-token-2022` writes it:
    /// 82-byte base, 83 bytes of zero padding, the `AccountType::Mint` byte,
    /// then the TLV entries. Building fixtures any other way is how the
    /// original offset and type-id bugs stayed hidden.
    fn make_extended_mint(extensions: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut data = make_mint_data(None, 1_000_000, 6, None);
        data.resize(BASE_ACCOUNT_LEN, 0);
        data.push(ACCOUNT_TYPE_MINT);
        for (type_id, value) in extensions {
            data.extend_from_slice(&type_id.to_le_bytes());
            data.extend_from_slice(&(value.len() as u16).to_le_bytes());
            data.extend_from_slice(value);
        }
        data
    }

    #[test]
    fn decode_mint_no_authority() {
        let data = make_mint_data(None, 1_000_000, 6, None);
        let mint = decode_mint(&data, "testMint111111111111111111111111111111111").unwrap();
        assert_eq!(mint.mint_authority, None);
        assert_eq!(mint.freeze_authority, None);
        assert_eq!(mint.supply, 1_000_000);
        assert_eq!(mint.decimals, 6);
        assert!(mint.is_initialized);
    }

    #[test]
    fn decode_mint_with_authority() {
        let key = [1u8; 32];
        let data = make_mint_data(Some(key), 500, 9, Some(key));
        let mint = decode_mint(&data, "testMint111111111111111111111111111111111").unwrap();
        assert!(mint.mint_authority.is_some());
        assert!(mint.freeze_authority.is_some());
    }

    #[test]
    fn decode_mint_too_short() {
        let data = vec![0u8; 10];
        assert!(decode_mint(&data, "test").is_err());
    }

    #[test]
    fn plain_mint_has_no_extensions() {
        let data = make_mint_data(None, 1_000_000, 6, None);
        assert!(decode_extensions(&data).unwrap().is_empty());
    }

    #[test]
    fn decode_extensions_tlv() {
        // NonTransferable (type 9, empty payload) then PermanentDelegate
        // (type 12, 32-byte delegate).
        let delegate = [7u8; 32];
        let data = make_extended_mint(&[
            (EXT_NON_TRANSFERABLE, vec![]),
            (EXT_PERMANENT_DELEGATE, delegate.to_vec()),
        ]);

        let exts = decode_extensions(&data).unwrap();
        assert_eq!(exts.len(), 2);
        assert!(matches!(exts[0], Extension::NonTransferable));
        match &exts[1] {
            Extension::PermanentDelegate { delegate: got } => {
                assert_eq!(*got, crate::encoding::encode_base58(&delegate));
            }
            other => panic!("unexpected extension {other:?}"),
        }
    }

    #[test]
    fn decode_transfer_fee_reads_worst_case_schedule() {
        // 108-byte TransferFeeConfig. The older schedule is the worse one here.
        let mut value = vec![0u8; 108];
        // older @72: epoch 0, max fee 5_000, 1_000 bps (10%)
        value[72..80].copy_from_slice(&0u64.to_le_bytes());
        value[80..88].copy_from_slice(&5_000u64.to_le_bytes());
        value[88..90].copy_from_slice(&1_000u16.to_le_bytes());
        // newer @90: epoch 100, max fee 100, 10 bps (0.1%)
        value[90..98].copy_from_slice(&100u64.to_le_bytes());
        value[98..106].copy_from_slice(&100u64.to_le_bytes());
        value[106..108].copy_from_slice(&10u16.to_le_bytes());

        let data = make_extended_mint(&[(EXT_TRANSFER_FEE_CONFIG, value)]);
        let exts = decode_extensions(&data).unwrap();
        match &exts[0] {
            Extension::TransferFee {
                fee_basis_points,
                max_fee,
            } => {
                assert_eq!(*fee_basis_points, 1_000, "must report the worse schedule");
                assert_eq!(*max_fee, 5_000);
            }
            other => panic!("unexpected extension {other:?}"),
        }
    }

    #[test]
    fn decode_transfer_hook_reads_program_id_not_authority() {
        let authority = [1u8; 32];
        let program = [9u8; 32];
        let mut value = vec![0u8; 64];
        value[..32].copy_from_slice(&authority);
        value[32..].copy_from_slice(&program);

        let data = make_extended_mint(&[(EXT_TRANSFER_HOOK, value)]);
        let exts = decode_extensions(&data).unwrap();
        match &exts[0] {
            Extension::TransferHook { program_id } => {
                assert_eq!(
                    program_id.as_deref(),
                    Some(crate::encoding::encode_base58(&program).as_str()),
                    "must read program_id at offset 32, not the authority at 0"
                );
            }
            other => panic!("unexpected extension {other:?}"),
        }
    }

    #[test]
    fn decode_transfer_hook_unset_program_is_none() {
        let data = make_extended_mint(&[(EXT_TRANSFER_HOOK, vec![0u8; 64])]);
        let exts = decode_extensions(&data).unwrap();
        match &exts[0] {
            Extension::TransferHook { program_id } => assert_eq!(program_id, &None),
            other => panic!("unexpected extension {other:?}"),
        }
    }

    #[test]
    fn decode_interest_bearing_reads_current_rate() {
        // 52-byte payload; current_rate sits at 50..52, not right after the
        // 32-byte authority.
        let mut value = vec![0u8; 52];
        value[40..42].copy_from_slice(&125i16.to_le_bytes());
        value[50..52].copy_from_slice(&250i16.to_le_bytes());

        let data = make_extended_mint(&[(EXT_INTEREST_BEARING_CONFIG, value)]);
        let exts = decode_extensions(&data).unwrap();
        match &exts[0] {
            Extension::InterestBearing { rate, .. } => assert_eq!(*rate, 250),
            other => panic!("unexpected extension {other:?}"),
        }
    }

    #[test]
    fn decode_default_account_state_uses_canonical_values() {
        let data = make_extended_mint(&[(EXT_DEFAULT_ACCOUNT_STATE, vec![2])]);
        let exts = decode_extensions(&data).unwrap();
        assert!(
            matches!(&exts[0], Extension::DefaultAccountState { state } if state == "frozen"),
            "AccountState 2 is Frozen"
        );
    }

    #[test]
    fn recognised_type_with_short_payload_is_an_error() {
        // A permanent delegate declared with a 4-byte payload cannot be decoded.
        // Reporting it as `Unknown` would drop a hard-red signal.
        let data = make_extended_mint(&[(EXT_PERMANENT_DELEGATE, vec![1, 2, 3, 4])]);
        assert!(decode_extensions(&data).is_err());
    }

    #[test]
    fn unrecognised_type_is_unknown_not_fatal() {
        let data = make_extended_mint(&[(99, vec![0u8; 8])]);
        let exts = decode_extensions(&data).unwrap();
        assert!(matches!(exts[0], Extension::Unknown { type_id: 99 }));
    }

    #[test]
    fn rejects_non_mint_account_type() {
        let mut data = make_extended_mint(&[]);
        data[ACCOUNT_TYPE_OFFSET] = 2; // TokenAccount
        assert!(decode_extensions(&data).is_err());
    }

    #[test]
    fn rejects_nonzero_padding() {
        let mut data = make_extended_mint(&[(EXT_NON_TRANSFERABLE, vec![])]);
        data[100] = 0xff;
        assert!(decode_extensions(&data).is_err());
    }

    #[test]
    fn rejects_truncated_extended_mint() {
        // Longer than a plain mint but shorter than the AccountType byte.
        let data = vec![0u8; 100];
        assert!(decode_extensions(&data).is_err());
    }

    #[test]
    fn extensions_live_after_the_padding_not_at_offset_82() {
        // Regression: TLV used to be read from offset 82, which for a real
        // extended mint lands in the zero padding and never reaches the
        // extensions at 166.
        let data = make_extended_mint(&[(EXT_NON_TRANSFERABLE, vec![])]);
        assert_eq!(data.len(), TLV_START + 4, "header only, empty payload");
        assert_eq!(
            u16::from_le_bytes([data[TLV_START], data[TLV_START + 1]]),
            EXT_NON_TRANSFERABLE
        );
        // The old start offset is inside the padding and holds zeroes.
        assert_eq!(u16::from_le_bytes([data[82], data[83]]), 0);

        let exts = decode_extensions(&data).unwrap();
        assert_eq!(exts.len(), 1);
        assert!(matches!(exts[0], Extension::NonTransferable));
    }
}
