//! Pure verification of finalized raw (`encoding: json`) Solana RPC transactions.
//! No ATA heuristic, parsed-program labels, floating point, or network access is used.
use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Utc};
use serde_json::Value;
use zeroclaw_solana_core::network::SolanaNetwork;

const TOKEN_PROGRAM: &str = "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA";
const DECIMALS: u8 = zeroclaw_solana_core::amount::USDC_DECIMALS;
// All standard SPL Token instruction payloads fit comfortably within this bound.
const MAX_INSTRUCTION_DATA: usize = 2048;

pub struct ExpectedPayment {
    pub reference: String,
    pub recipient: String,
    pub network: SolanaNetwork,
    pub mint: String,
    pub amount: u64,
    pub decimals: u8,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub struct VerifiedTransfer {
    pub signature: String,
    pub transfer_index: String,
    pub slot: u64,
    pub block_time: DateTime<Utc>,
    pub amount: u64,
    pub late: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    Malformed,
    Unsupported,
    MissingBlockTime,
}

struct Account<'a> {
    key: &'a str,
    signer: bool,
    writable: bool,
}

struct Instruction {
    program: usize,
    accounts: Vec<usize>,
    data: Vec<u8>,
    index: String,
}

#[derive(Clone)]
struct Balance<'a> {
    mint: &'a str,
    owner: Option<&'a str>,
    program: Option<&'a str>,
    decimals: u8,
    amount: u64,
}

fn field<'a>(value: &'a Value, name: &str) -> Result<&'a Value, VerifyError> {
    value.get(name).ok_or(VerifyError::Malformed)
}

fn array(value: &Value) -> Result<&Vec<Value>, VerifyError> {
    value.as_array().ok_or(VerifyError::Malformed)
}

fn uint(value: &Value) -> Result<u64, VerifyError> {
    value.as_u64().ok_or(VerifyError::Malformed)
}

fn index(value: &Value, length: usize) -> Result<usize, VerifyError> {
    let index = usize::try_from(uint(value)?).map_err(|_| VerifyError::Malformed)?;
    if index >= length {
        return Err(VerifyError::Malformed);
    }
    Ok(index)
}

fn base58(value: &str, length: usize) -> Result<(), VerifyError> {
    if value.len() > length * 2 {
        return Err(VerifyError::Malformed);
    }
    let bytes = bs58::decode(value)
        .into_vec()
        .map_err(|_| VerifyError::Malformed)?;
    if bytes.len() != length || bs58::encode(bytes).into_string() != value {
        return Err(VerifyError::Malformed);
    }
    Ok(())
}

fn key(value: &Value) -> Result<&str, VerifyError> {
    let key = value.as_str().ok_or(VerifyError::Malformed)?;
    base58(key, 32)?;
    Ok(key)
}

fn raw_amount(value: &Value) -> Result<u64, VerifyError> {
    let text = value.as_str().ok_or(VerifyError::Malformed)?;
    if text.is_empty()
        || text.len() > 20
        || !text.bytes().all(|b| b.is_ascii_digit())
        || (text.len() > 1 && text.starts_with('0'))
    {
        return Err(VerifyError::Malformed);
    }
    text.parse().map_err(|_| VerifyError::Malformed)
}

fn accounts<'a>(
    message: &'a Value,
    meta: &'a Value,
    v0: bool,
) -> Result<Vec<Account<'a>>, VerifyError> {
    let static_keys = array(field(message, "accountKeys")?)?;
    if static_keys.is_empty() || static_keys.len() > 256 {
        return Err(VerifyError::Malformed);
    }
    let header = field(message, "header")?;
    let header_byte = |name| -> Result<usize, VerifyError> {
        Ok(usize::from(
            u8::try_from(uint(field(header, name)?)?).map_err(|_| VerifyError::Malformed)?,
        ))
    };
    let signed = header_byte("numRequiredSignatures")?;
    let readonly_signed = header_byte("numReadonlySignedAccounts")?;
    let readonly_unsigned = header_byte("numReadonlyUnsignedAccounts")?;
    if signed == 0
        || signed > static_keys.len()
        || readonly_signed >= signed
        || readonly_unsigned > static_keys.len() - signed
    {
        return Err(VerifyError::Malformed);
    }
    key(field(message, "recentBlockhash")?)?;
    let mut keys = Vec::new();
    for (i, value) in static_keys.iter().enumerate() {
        keys.push(Account {
            key: key(value)?,
            signer: i < signed,
            writable: if i < signed {
                i < signed - readonly_signed
            } else {
                i < static_keys.len() - readonly_unsigned
            },
        });
    }
    let mut loaded_counts = [0usize; 2];
    match meta.get("loadedAddresses") {
        Some(loaded) if !loaded.is_null() => {
            for (group, writable) in [("writable", true), ("readonly", false)] {
                let values = array(field(loaded, group)?)?;
                loaded_counts[usize::from(!writable)] = values.len();
                if !v0 && !values.is_empty() {
                    return Err(VerifyError::Malformed);
                }
                for value in values {
                    keys.push(Account {
                        key: key(value)?,
                        signer: false,
                        writable,
                    });
                }
            }
        }
        _ if v0 => return Err(VerifyError::Malformed),
        _ => {}
    }
    let mut lookup_counts = [0usize; 2];
    match message.get("addressTableLookups") {
        Some(lookups) => {
            let lookups = array(lookups)?;
            if !v0 && !lookups.is_empty() {
                return Err(VerifyError::Malformed);
            }
            for lookup in lookups {
                key(field(lookup, "accountKey")?)?;
                for (i, group) in ["writableIndexes", "readonlyIndexes"].iter().enumerate() {
                    let indices = array(field(lookup, group)?)?;
                    for value in indices {
                        index(value, 256)?;
                    }
                    lookup_counts[i] = lookup_counts[i]
                        .checked_add(indices.len())
                        .ok_or(VerifyError::Malformed)?;
                }
            }
        }
        None if v0 => return Err(VerifyError::Malformed),
        None => {}
    }
    if lookup_counts != loaded_counts || keys.len() > 256 {
        return Err(VerifyError::Malformed);
    }
    let mut unique = HashSet::new();
    if keys.iter().any(|account| !unique.insert(account.key)) {
        return Err(VerifyError::Malformed);
    }
    Ok(keys)
}

fn instruction(value: &Value, length: usize, position: String) -> Result<Instruction, VerifyError> {
    // Parsed instructions cannot masquerade as raw SPL instructions.
    if value.get("parsed").is_some() || value.get("program").is_some() {
        return Err(VerifyError::Unsupported);
    }
    let program = index(field(value, "programIdIndex")?, length)?;
    let accounts = array(field(value, "accounts")?)?
        .iter()
        .map(|value| index(value, length))
        .collect::<Result<Vec<_>, _>>()?;
    let text = field(value, "data")?
        .as_str()
        .ok_or(VerifyError::Malformed)?;
    if text.len() > MAX_INSTRUCTION_DATA {
        return Err(VerifyError::Unsupported);
    }
    let data = bs58::decode(text)
        .into_vec()
        .map_err(|_| VerifyError::Malformed)?;
    if bs58::encode(&data).into_string() != text {
        return Err(VerifyError::Malformed);
    }
    Ok(Instruction {
        program,
        accounts,
        data,
        index: position,
    })
}

fn instructions(
    message: &Value,
    meta: &Value,
    length: usize,
) -> Result<Vec<Instruction>, VerifyError> {
    let outer = array(field(message, "instructions")?)?;
    let mut result = Vec::new();
    for (i, value) in outer.iter().enumerate() {
        result.push(instruction(value, length, format!("outer:{i}"))?);
    }
    match meta.get("innerInstructions") {
        // Null means recording was unavailable, not proof that no CPI ran. Without
        // the complete instruction list the total-incoming bound cannot be proven.
        Some(Value::Null) | None => return Err(VerifyError::Unsupported),
        Some(value) => {
            let mut seen = HashSet::new();
            for group in array(value)? {
                let parent = index(field(group, "index")?, outer.len())?;
                if !seen.insert(parent) {
                    return Err(VerifyError::Malformed);
                }
                for (i, value) in array(field(group, "instructions")?)?.iter().enumerate() {
                    result.push(instruction(value, length, format!("inner:{parent}:{i}"))?);
                }
            }
        }
    }
    Ok(result)
}

fn balances<'a>(
    meta: &'a Value,
    name: &str,
    length: usize,
    expected_mint: &str,
) -> Result<BTreeMap<usize, Balance<'a>>, VerifyError> {
    let mut balances = BTreeMap::new();
    for value in array(field(meta, name)?)? {
        let account = index(field(value, "accountIndex")?, length)?;
        let mint = key(field(value, "mint")?)?;
        let owner = match value.get("owner") {
            Some(value) => Some(key(value)?),
            None if mint != expected_mint => None,
            None => return Err(VerifyError::Malformed),
        };
        let program = value.get("programId").map(key).transpose()?;
        let token = field(value, "uiTokenAmount")?;
        let decimals =
            u8::try_from(uint(field(token, "decimals")?)?).map_err(|_| VerifyError::Malformed)?;
        if mint == expected_mint && decimals != DECIMALS {
            return Err(VerifyError::Malformed);
        }
        let amount = raw_amount(field(token, "amount")?)?;
        if balances
            .insert(
                account,
                Balance {
                    mint,
                    owner,
                    program,
                    decimals,
                    amount,
                },
            )
            .is_some()
        {
            return Err(VerifyError::Malformed);
        }
    }
    Ok(balances)
}

/// Proves exactly one positive transfer bearing the invoice reference. Underpayments
/// remain evidence; only the caller/store decides whether an invoice is fully covered.
/// Complete inner-instruction recording is required, including an empty array for
/// transactions without CPI; missing/null recording is unsupported, not empty.
/// Time windows use RPC seconds: `created_at.timestamp()` is inclusive, while
/// `expires_at.timestamp()` is exclusive (both subsecond timestamps are floored).
pub fn verify_transfer(
    expected: &ExpectedPayment,
    signature: &str,
    tx: &Value,
) -> Result<Option<VerifiedTransfer>, VerifyError> {
    if expected.mint != expected.network.usdc_mint() || expected.decimals != DECIMALS {
        return Err(VerifyError::Unsupported);
    }
    base58(&expected.reference, 32)?;
    base58(&expected.recipient, 32)?;
    base58(signature, 64)?;
    if expected.amount == 0 || expected.expires_at <= expected.created_at {
        return Err(VerifyError::Malformed);
    }
    let meta = field(tx, "meta")?;
    let err = field(meta, "err")?;
    if !err.is_null() {
        return Ok(None);
    }
    let v0 = match tx.get("version") {
        Some(Value::String(version)) if version == "legacy" => false,
        Some(version) if version.as_u64() == Some(0) => true,
        _ => return Err(VerifyError::Unsupported),
    };
    let slot = uint(field(tx, "slot")?)?;
    let time = tx
        .get("blockTime")
        .filter(|v| !v.is_null())
        .ok_or(VerifyError::MissingBlockTime)?;
    let seconds = time
        .as_i64()
        .filter(|time| *time >= 0)
        .ok_or(VerifyError::Malformed)?;
    let block_time = DateTime::from_timestamp(seconds, 0).ok_or(VerifyError::Malformed)?;
    let transaction = field(tx, "transaction")?;
    let message = field(transaction, "message")?;
    let keys = accounts(message, meta, v0)?;
    let signatures = array(field(transaction, "signatures")?)?;
    if signatures.len() != keys.iter().filter(|k| k.signer).count() {
        return Err(VerifyError::Malformed);
    }
    for value in signatures {
        base58(value.as_str().ok_or(VerifyError::Malformed)?, 64)?;
    }
    if signatures.first().and_then(Value::as_str) != Some(signature) {
        return Ok(None);
    }
    let instructions = instructions(message, meta, keys.len())?;
    let pre = balances(meta, "preTokenBalances", keys.len(), &expected.mint)?;
    let post = balances(meta, "postTokenBalances", keys.len(), &expected.mint)?;
    // Metadata from another token implementation cannot establish USDC ownership.
    if pre.values().chain(post.values()).any(|balance| {
        balance.mint == expected.mint
            && balance
                .program
                .is_some_and(|program| program != TOKEN_PROGRAM)
    }) {
        return Ok(None);
    }
    for (account, before) in &pre {
        if let Some(after) = post.get(account) {
            if before.mint != after.mint
                || before.owner != after.owner
                || before.decimals != after.decimals
            {
                return Err(VerifyError::Malformed);
            }
        }
    }
    let owned = |balance: &Balance<'_>| {
        balance.mint == expected.mint && balance.owner == Some(expected.recipient.as_str())
    };
    let mut net = 0i128;
    let mut recipient_accounts = HashSet::new();
    for (account, balance) in &pre {
        if owned(balance) {
            recipient_accounts.insert(*account);
            net = net
                .checked_sub(i128::from(balance.amount))
                .ok_or(VerifyError::Malformed)?;
        }
    }
    for (account, balance) in &post {
        if owned(balance) {
            recipient_accounts.insert(*account);
            net = net
                .checked_add(i128::from(balance.amount))
                .ok_or(VerifyError::Malformed)?;
        }
    }
    let mut incoming = 0u128;
    let mut matched = None;
    let mut matches = 0usize;
    for instruction in instructions {
        if keys[instruction.program].key != TOKEN_PROGRAM {
            continue;
        }
        let (source, destination, authority, amount) = match instruction.data.first() {
            Some(3) => {
                if instruction.data.len() != 9 || instruction.accounts.len() < 3 {
                    return Err(VerifyError::Malformed);
                }
                (
                    instruction.accounts[0],
                    instruction.accounts[1],
                    2,
                    u64::from_le_bytes(instruction.data[1..9].try_into().unwrap()),
                )
            }
            Some(12) => {
                if instruction.data.len() != 10 || instruction.accounts.len() < 4 {
                    return Err(VerifyError::Malformed);
                }
                let mint = instruction.accounts[1];
                let destination = instruction.accounts[2];
                // Missing destination metadata must not hide another incoming transfer.
                let balance = post
                    .get(&destination)
                    .or_else(|| pre.get(&destination))
                    .ok_or(VerifyError::Malformed)?;
                if keys[mint].key != balance.mint || instruction.data[9] != balance.decimals {
                    return Ok(None);
                }
                (
                    instruction.accounts[0],
                    destination,
                    3,
                    u64::from_le_bytes(instruction.data[1..9].try_into().unwrap()),
                )
            }
            _ => continue,
        };
        let destination_balance = post
            .get(&destination)
            .or_else(|| pre.get(&destination))
            .ok_or(VerifyError::Malformed)?;
        if let Some(source_balance) = post.get(&source).or_else(|| pre.get(&source)) {
            if source_balance.mint != destination_balance.mint {
                return Ok(None);
            }
        }
        if !recipient_accounts.contains(&destination) {
            continue;
        }
        if !keys[source].writable || !keys[destination].writable {
            return Err(VerifyError::Malformed);
        }
        // No source-owner heuristic: self-payments are included in incoming, but
        // contribute no net wallet credit and therefore fail the bound below.
        incoming = incoming
            .checked_add(u128::from(amount))
            .ok_or(VerifyError::Malformed)?;
        let has_reference = instruction.accounts[authority + 1..].iter().any(|i| {
            let account = &keys[*i];
            account.key == expected.reference && !account.signer && !account.writable
        });
        if has_reference {
            matches += 1;
            if source != destination && amount > 0 {
                matched = Some((instruction.index, amount));
            }
        }
    }
    if matches != 1
        || net < 0
        || (net as u128) < incoming
        || seconds < expected.created_at.timestamp()
    {
        return Ok(None);
    }
    Ok(matched.map(|(transfer_index, amount)| VerifiedTransfer {
        signature: signature.to_owned(),
        transfer_index,
        slot,
        block_time,
        amount,
        late: seconds >= expected.expires_at.timestamp(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DEVNET_USDC: &str = zeroclaw_solana_core::network::DEVNET_USDC_MINT;

    fn pk(byte: u8) -> String {
        bs58::encode([byte; 32]).into_string()
    }
    fn sig() -> String {
        bs58::encode([9; 64]).into_string()
    }
    fn expected() -> ExpectedPayment {
        ExpectedPayment {
            reference: pk(6),
            recipient: pk(7),
            network: SolanaNetwork::Devnet,
            mint: DEVNET_USDC.into(),
            amount: 1_000_000,
            decimals: 6,
            created_at: DateTime::from_timestamp(100, 500_000_000).unwrap(),
            expires_at: DateTime::from_timestamp(200, 500_000_000).unwrap(),
        }
    }
    fn data(amount: u64, checked: bool) -> String {
        let mut bytes = vec![if checked { 12 } else { 3 }];
        bytes.extend(amount.to_le_bytes());
        if checked {
            bytes.push(6);
        }
        bs58::encode(bytes).into_string()
    }
    fn balance(account: usize, owner: &str, amount: u64) -> Value {
        json!({"accountIndex":account, "mint":DEVNET_USDC, "owner":owner, "programId":TOKEN_PROGRAM,
            "uiTokenAmount":{"amount":amount.to_string(), "decimals":6, "uiAmount":null, "uiAmountString":"ignored"}})
    }
    fn fixture() -> Value {
        // Payer/authority, writable source+destination, readonly mint, program, reference.
        json!({"slot":123, "blockTime":150, "version":"legacy",
            "transaction":{"signatures":[sig()], "message":{
                "header":{"numRequiredSignatures":1,"numReadonlySignedAccounts":0,"numReadonlyUnsignedAccounts":3},
                "accountKeys":[pk(1),pk(2),pk(3),DEVNET_USDC,TOKEN_PROGRAM,pk(6)], "recentBlockhash":pk(8),
                "instructions":[{"programIdIndex":4,"accounts":[1,3,2,0,5],"data":data(1_000_000,true)}]}},
            "meta":{"err":null, "innerInstructions":[], "preTokenBalances":[balance(1,&pk(1),2_000_000),balance(2,&pk(7),0)],
                "postTokenBalances":[balance(1,&pk(1),1_000_000),balance(2,&pk(7),1_000_000)]}})
    }
    fn verify(tx: &Value) -> Result<Option<VerifiedTransfer>, VerifyError> {
        verify_transfer(&expected(), &sig(), tx)
    }
    fn no_payment(tx: &Value) {
        assert!(!matches!(verify(tx), Ok(Some(_))));
    }

    #[test]
    fn checked_unchecked_and_inner_raw_transfers() {
        let mut tx = fixture();
        let result = verify(&tx).unwrap().unwrap();
        assert_eq!(result.amount, 1_000_000);
        assert_eq!(result.transfer_index, "outer:0");
        assert_eq!(result.signature, sig());
        assert_eq!(result.slot, 123);
        assert_eq!(result.block_time, DateTime::from_timestamp(150, 0).unwrap());
        assert!(!result.late);
        tx["transaction"]["message"]["instructions"][0]["accounts"] = json!([1, 2, 0, 5]);
        tx["transaction"]["message"]["instructions"][0]["data"] = json!(data(1_000_000, false));
        assert!(verify(&tx).unwrap().is_some());
        let ix = tx["transaction"]["message"]["instructions"][0].clone();
        tx["transaction"]["message"]["instructions"][0] =
            json!({"programIdIndex":0,"accounts":[5],"data":""});
        tx["meta"]["innerInstructions"] = json!([{"index":0,"instructions":[ix]}]);
        assert_eq!(verify(&tx).unwrap().unwrap().transfer_index, "inner:0:0");
    }

    #[test]
    fn mainnet_invoice_verifies_only_against_mainnet_usdc() {
        let mut tx = fixture();
        let mint = SolanaNetwork::MainnetBeta.usdc_mint();
        tx["transaction"]["message"]["accountKeys"][3] = json!(mint);
        for field in ["preTokenBalances", "postTokenBalances"] {
            for balance in tx["meta"][field].as_array_mut().unwrap() {
                balance["mint"] = json!(mint);
            }
        }
        let mut expected = expected();
        expected.network = SolanaNetwork::MainnetBeta;
        expected.mint = mint.into();
        assert!(verify_transfer(&expected, &sig(), &tx).unwrap().is_some());

        expected.mint = DEVNET_USDC.into();
        assert_eq!(
            verify_transfer(&expected, &sig(), &tx).unwrap_err(),
            VerifyError::Unsupported
        );
    }

    #[test]
    fn v0_loaded_reference_and_destination_have_runtime_flags() {
        let mut tx = fixture();
        tx["version"] = json!(0);
        // Static: payer, source, mint, program. Loaded writable: destination; readonly: reference.
        tx["transaction"]["message"]["accountKeys"] =
            json!([pk(1), pk(2), DEVNET_USDC, TOKEN_PROGRAM]);
        tx["transaction"]["message"]["header"]["numReadonlyUnsignedAccounts"] = json!(2);
        tx["transaction"]["message"]["addressTableLookups"] =
            json!([{"accountKey":pk(10),"writableIndexes":[0],"readonlyIndexes":[1]}]);
        tx["meta"]["loadedAddresses"] = json!({"writable":[pk(3)],"readonly":[pk(6)]});
        tx["transaction"]["message"]["instructions"][0] =
            json!({"programIdIndex":3,"accounts":[1,2,4,0,5],"data":data(1_000_000,true)});
        tx["meta"]["preTokenBalances"][1]["accountIndex"] = json!(4);
        tx["meta"]["postTokenBalances"][1]["accountIndex"] = json!(4);
        assert!(verify(&tx).unwrap().is_some());
        tx["meta"]["loadedAddresses"] = json!({"writable":[pk(3),pk(6)],"readonly":[]});
        tx["transaction"]["message"]["addressTableLookups"][0] =
            json!({"accountKey":pk(10),"writableIndexes":[0,1],"readonlyIndexes":[]});
        no_payment(&tx);
    }

    #[test]
    fn reference_must_be_on_same_transfer_readonly_and_nonsigner() {
        let mut tx = fixture();
        tx["transaction"]["message"]["instructions"][0]["accounts"] = json!([1, 3, 2, 0]);
        tx["transaction"]["message"]["instructions"]
            .as_array_mut()
            .unwrap()
            .push(json!({"programIdIndex":0,"accounts":[5],"data":""}));
        assert!(verify(&tx).unwrap().is_none());
        let mut tx = fixture();
        // Swap reference with writable source while preserving key uniqueness.
        tx["transaction"]["message"]["accountKeys"][1] = json!(pk(6));
        tx["transaction"]["message"]["accountKeys"][5] = json!(pk(2));
        tx["transaction"]["message"]["instructions"][0]["accounts"] = json!([5, 3, 2, 0, 1]);
        no_payment(&tx);
        let mut tx = fixture();
        tx["transaction"]["message"]["accountKeys"][0] = json!(pk(6));
        tx["transaction"]["message"]["accountKeys"][5] = json!(pk(1));
        tx["transaction"]["message"]["instructions"][0]["accounts"] = json!([1, 3, 2, 0, 0]);
        assert!(verify(&tx).unwrap().is_none());
        // A readonly signer (second signer) is not an invoice reference either.
        let mut tx = fixture();
        tx["transaction"]["message"]["accountKeys"] =
            json!([pk(1), pk(6), pk(2), pk(3), DEVNET_USDC, TOKEN_PROGRAM]);
        tx["transaction"]["message"]["header"] = json!({"numRequiredSignatures":2,"numReadonlySignedAccounts":1,"numReadonlyUnsignedAccounts":2});
        tx["transaction"]["signatures"] = json!([sig(), bs58::encode([10; 64]).into_string()]);
        tx["transaction"]["message"]["instructions"][0] =
            json!({"programIdIndex":5,"accounts":[2,4,3,0,1],"data":data(1_000_000,true)});
        for name in ["preTokenBalances", "postTokenBalances"] {
            tx["meta"][name][0]["accountIndex"] = json!(2);
            tx["meta"][name][1]["accountIndex"] = json!(3);
        }
        assert!(verify(&tx).unwrap().is_none());
    }

    #[test]
    fn spoofed_program_mint_recipient_and_failed_transactions_never_pay() {
        for (pointer, replacement) in [
            ("/transaction/message/accountKeys/4", json!(pk(11))),
            ("/transaction/message/accountKeys/3", json!(pk(11))),
            (
                "/meta/err",
                json!({"InstructionError":[0,"InvalidArgument"]}),
            ),
            (
                "/transaction/signatures/0",
                json!(bs58::encode([11; 64]).into_string()),
            ),
            ("/meta/postTokenBalances/1/owner", json!(pk(11))),
            ("/meta/postTokenBalances/1/mint", json!(pk(11))),
            ("/meta/postTokenBalances/1/uiTokenAmount/decimals", json!(9)),
        ] {
            let mut tx = fixture();
            *tx.pointer_mut(pointer).unwrap() = replacement;
            no_payment(&tx);
        }
        let mut tx = fixture();
        for name in ["preTokenBalances", "postTokenBalances"] {
            tx["meta"][name][1]["owner"] = json!(pk(11));
        }
        assert!(verify(&tx).unwrap().is_none());
        let mut tx = fixture();
        tx["transaction"]["message"]["instructions"][0] = json!({"program":"spl-token","parsed":{"type":"transferChecked","info":{}},"accounts":[1,3,2,0,5]});
        assert_eq!(verify(&tx).unwrap_err(), VerifyError::Unsupported);
    }

    #[test]
    fn strict_metadata_numbers_signatures_and_binary_data() {
        for (pointer, replacement) in [
            ("/slot", json!(123.0)),
            ("/slot", json!(-1)),
            ("/transaction/signatures/0", json!("bad")),
            (
                "/transaction/message/header/numReadonlySignedAccounts",
                json!(1),
            ),
            (
                "/transaction/message/header/numReadonlyUnsignedAccounts",
                json!(10),
            ),
            (
                "/transaction/message/accountKeys/1",
                json!({"pubkey":pk(2)}),
            ),
            ("/transaction/message/accountKeys/1", json!(pk(3))),
            ("/transaction/message/instructions/0/accounts/0", json!(99)),
            ("/transaction/message/instructions/0/data", json!("0")),
            (
                "/transaction/message/instructions/0/data",
                json!(bs58::encode([12, 0]).into_string()),
            ),
            ("/meta/postTokenBalances/1/owner", Value::Null),
            ("/meta/postTokenBalances/1/accountIndex", json!(99)),
            (
                "/meta/postTokenBalances/1/uiTokenAmount/amount",
                json!(1_000_000),
            ),
            (
                "/meta/postTokenBalances/1/uiTokenAmount/amount",
                json!("01000000"),
            ),
            (
                "/meta/postTokenBalances/1/uiTokenAmount/amount",
                json!("18446744073709551616"),
            ),
            (
                "/meta/postTokenBalances/1/uiTokenAmount/amount",
                json!("1e6"),
            ),
            (
                "/meta/postTokenBalances/1/uiTokenAmount/amount",
                json!("1.0"),
            ),
            (
                "/meta/postTokenBalances/1/uiTokenAmount/amount",
                json!("+1"),
            ),
            ("/meta/preTokenBalances", Value::Null),
            ("/meta", Value::Null),
            ("/version", json!(1)),
            ("/version", json!(0.0)),
        ] {
            let mut tx = fixture();
            *tx.pointer_mut(pointer).unwrap() = replacement;
            no_payment(&tx);
        }
        for name in ["err", "preTokenBalances", "postTokenBalances"] {
            let mut tx = fixture();
            tx["meta"].as_object_mut().unwrap().remove(name);
            no_payment(&tx);
        }
        let mut tx = fixture();
        tx["meta"]["postTokenBalances"][1]
            .as_object_mut()
            .unwrap()
            .remove("owner");
        no_payment(&tx);
        let mut tx = fixture();
        let duplicate = tx["meta"]["postTokenBalances"][1].clone();
        tx["meta"]["postTokenBalances"]
            .as_array_mut()
            .unwrap()
            .push(duplicate);
        no_payment(&tx);
    }

    #[test]
    fn no_self_payments_debit_offsets_or_ambiguous_reference_transfers() {
        let mut tx = fixture();
        for name in ["preTokenBalances", "postTokenBalances"] {
            tx["meta"][name][0]["owner"] = json!(pk(7));
        }
        assert!(verify(&tx).unwrap().is_none());
        let mut tx = fixture();
        tx["transaction"]["message"]["instructions"][0]["accounts"] = json!([2, 3, 2, 0, 5]);
        assert!(verify(&tx).unwrap().is_none());
        let mut tx = fixture();
        tx["meta"]["postTokenBalances"][1]["uiTokenAmount"]["amount"] = json!("999999");
        assert!(verify(&tx).unwrap().is_none());
        let mut tx = fixture();
        let ix = tx["transaction"]["message"]["instructions"][0].clone();
        tx["transaction"]["message"]["instructions"]
            .as_array_mut()
            .unwrap()
            .push(ix.clone());
        tx["meta"]["postTokenBalances"][1]["uiTokenAmount"]["amount"] = json!("2000000");
        assert!(verify(&tx).unwrap().is_none());
        // A second reference cannot independently claim the same transaction net credit.
        tx["transaction"]["message"]["accountKeys"]
            .as_array_mut()
            .unwrap()
            .push(json!(pk(12)));
        tx["transaction"]["message"]["header"]["numReadonlyUnsignedAccounts"] = json!(4);
        tx["transaction"]["message"]["instructions"][1]["accounts"] = json!([1, 3, 2, 0, 6]);
        tx["meta"]["postTokenBalances"][1]["uiTokenAmount"]["amount"] = json!("1000000");
        assert!(verify(&tx).unwrap().is_none());
        tx["meta"]["postTokenBalances"][1]["uiTokenAmount"]["amount"] = json!("2000000");
        assert!(verify(&tx).unwrap().is_some());
        let mut other = expected();
        other.reference = pk(12);
        assert!(verify_transfer(&other, &sig(), &tx).unwrap().is_some());
        // An unreferenced inner incoming transfer also participates in the bound.
        tx["transaction"]["message"]["instructions"]
            .as_array_mut()
            .unwrap()
            .pop();
        let mut inner = ix;
        inner["accounts"] = json!([1, 3, 2, 0]);
        tx["meta"]["innerInstructions"] = json!([{"index":0,"instructions":[inner]}]);
        tx["meta"]["postTokenBalances"][1]["uiTokenAmount"]["amount"] = json!("1000000");
        assert!(verify(&tx).unwrap().is_none());
    }

    #[test]
    fn account_creation_closure_and_exact_large_amounts() {
        let mut tx = fixture();
        tx["meta"]["preTokenBalances"].as_array_mut().unwrap().pop();
        assert!(verify(&tx).unwrap().is_some());
        let mut tx = fixture();
        tx["meta"]["postTokenBalances"]
            .as_array_mut()
            .unwrap()
            .remove(0);
        assert!(verify(&tx).unwrap().is_some());
        // Recipient loses value through a closed account: subtract its pre balance.
        let mut tx = fixture();
        tx["meta"]["preTokenBalances"][0]["owner"] = json!(pk(7));
        tx["meta"]["postTokenBalances"]
            .as_array_mut()
            .unwrap()
            .remove(0);
        assert!(verify(&tx).unwrap().is_none());
        let mut tx = fixture();
        tx["transaction"]["message"]["instructions"][0]["data"] = json!(data(u64::MAX, true));
        tx["meta"]["postTokenBalances"][1]["uiTokenAmount"]["amount"] = json!(u64::MAX.to_string());
        assert_eq!(verify(&tx).unwrap().unwrap().amount, u64::MAX);
    }

    #[test]
    fn missing_or_inconsistent_destination_evidence_is_never_zero_filled() {
        for checked in [false, true] {
            let mut tx = fixture();
            if !checked {
                tx["transaction"]["message"]["instructions"][0]["accounts"] = json!([1, 2, 0, 5]);
                tx["transaction"]["message"]["instructions"][0]["data"] =
                    json!(data(1_000_000, false));
            }
            // Neither side describes the destination; do not infer its mint/owner.
            for name in ["preTokenBalances", "postTokenBalances"] {
                tx["meta"][name].as_array_mut().unwrap().pop();
            }
            assert_eq!(verify(&tx).unwrap_err(), VerifyError::Malformed);
        }
        for name in ["preTokenBalances", "postTokenBalances"] {
            for field in ["owner", "mint", "uiTokenAmount"] {
                let mut tx = fixture();
                tx["meta"][name][1].as_object_mut().unwrap().remove(field);
                assert_eq!(verify(&tx).unwrap_err(), VerifyError::Malformed);
            }
        }
        let mut tx = fixture();
        let mut bytes = vec![12];
        bytes.extend(1_000_000u64.to_le_bytes());
        bytes.push(9);
        tx["transaction"]["message"]["instructions"][0]["data"] =
            json!(bs58::encode(bytes).into_string());
        assert!(verify(&tx).unwrap().is_none());
        let mut tx = fixture();
        for name in ["preTokenBalances", "postTokenBalances"] {
            tx["meta"][name][1]["mint"] = json!(pk(20));
        }
        assert!(verify(&tx).unwrap().is_none());
    }

    #[test]
    fn wallet_net_covers_all_recipient_accounts_without_u64_aggregate_overflow() {
        let mut tx = fixture();
        tx["transaction"]["message"]["accountKeys"]
            .as_array_mut()
            .unwrap()
            .insert(3, json!(pk(13)));
        tx["transaction"]["message"]["instructions"][0] =
            json!({"programIdIndex":5,"accounts":[1,4,2,0,6],"data":data(1_000_000,true)});
        tx["meta"]["preTokenBalances"]
            .as_array_mut()
            .unwrap()
            .push(balance(3, &pk(7), 2_000_000));
        tx["meta"]["postTokenBalances"]
            .as_array_mut()
            .unwrap()
            .push(balance(3, &pk(7), 1_000_000));
        // A debit from another recipient-owned token account offsets the candidate.
        tx["transaction"]["message"]["instructions"]
            .as_array_mut()
            .unwrap()
            .push(json!({"programIdIndex":5,"accounts":[3,4,1,0],"data":data(1_000_000,true)}));
        assert!(verify(&tx).unwrap().is_none());
        // Unknown SPL operations cannot hide the offset either.
        tx["transaction"]["message"]["instructions"][1]["data"] =
            json!(bs58::encode([8]).into_string());
        assert!(verify(&tx).unwrap().is_none());
        // Independent recipient accounts can collectively receive more than u64::MAX;
        // evidence still reports only the one reference-bearing instruction's amount.
        tx["transaction"]["message"]["instructions"][0]["data"] = json!(data(u64::MAX, true));
        tx["transaction"]["message"]["instructions"][1] =
            json!({"programIdIndex":5,"accounts":[1,3,0],"data":data(u64::MAX,false)});
        tx["meta"]["preTokenBalances"][2]["uiTokenAmount"]["amount"] = json!("0");
        for account in [1, 2] {
            tx["meta"]["postTokenBalances"][account]["uiTokenAmount"]["amount"] =
                json!(u64::MAX.to_string());
        }
        assert_eq!(verify(&tx).unwrap().unwrap().amount, u64::MAX);
    }

    #[test]
    fn malformed_inner_groups_and_loaded_metadata_fail_closed() {
        let ix = fixture()["transaction"]["message"]["instructions"][0].clone();
        for groups in [
            json!([{"index":1,"instructions":[ix]}]),
            json!([{"index":0,"instructions":[]},{"index":0,"instructions":[]}]),
            json!([{"index":0,"instructions":[{"programIdIndex":99,"accounts":[],"data":""}]}]),
            json!({"index":0,"instructions":[]}),
        ] {
            let mut tx = fixture();
            tx["meta"]["innerInstructions"] = groups;
            assert_eq!(verify(&tx).unwrap_err(), VerifyError::Malformed);
        }
        let mut tx = fixture();
        tx["meta"]["loadedAddresses"] = json!({"writable":[pk(15)],"readonly":[]});
        assert_eq!(verify(&tx).unwrap_err(), VerifyError::Malformed);
        tx["version"] = json!(0);
        tx["transaction"]["message"]["addressTableLookups"] = json!([]);
        assert_eq!(verify(&tx).unwrap_err(), VerifyError::Malformed);
        tx["meta"]["loadedAddresses"] = json!({"writable":[],"readonly":[]});
        assert!(verify(&tx).unwrap().is_some());
        tx["meta"]
            .as_object_mut()
            .unwrap()
            .remove("loadedAddresses");
        assert_eq!(verify(&tx).unwrap_err(), VerifyError::Malformed);
        let mut tx = fixture();
        tx["meta"]["innerInstructions"] = Value::Null;
        assert_eq!(verify(&tx).unwrap_err(), VerifyError::Unsupported);
        tx["meta"]
            .as_object_mut()
            .unwrap()
            .remove("innerInstructions");
        assert_eq!(verify(&tx).unwrap_err(), VerifyError::Unsupported);
    }

    #[test]
    fn unsupported_token_programs_are_no_match() {
        let mut tx = fixture();
        tx["transaction"]["message"]["accountKeys"][4] = json!(pk(20));
        assert!(verify(&tx).unwrap().is_none());
        for name in ["preTokenBalances", "postTokenBalances"] {
            let mut tx = fixture();
            tx["meta"][name][1]["programId"] = json!(pk(20));
            assert!(verify(&tx).unwrap().is_none());
        }
    }

    #[test]
    fn invoice_terms_are_devnet_usdc_and_positive() {
        for (mint, decimals, amount) in [
            (pk(20), 6, 1),
            (DEVNET_USDC.to_owned(), 9, 1),
            (DEVNET_USDC.to_owned(), 6, 0),
        ] {
            let mut expected = expected();
            expected.mint = mint;
            expected.decimals = decimals;
            expected.amount = amount;
            assert!(verify_transfer(&expected, &sig(), &fixture()).is_err());
        }
        let mut expected = expected();
        expected.expires_at = expected.created_at;
        assert_eq!(
            verify_transfer(&expected, &sig(), &fixture()).unwrap_err(),
            VerifyError::Malformed
        );
    }

    #[test]
    fn underpayments_and_second_precision_window() {
        let mut tx = fixture();
        tx["transaction"]["message"]["instructions"][0]["data"] = json!(data(1, true));
        tx["meta"]["postTokenBalances"][1]["uiTokenAmount"]["amount"] = json!("1");
        assert_eq!(verify(&tx).unwrap().unwrap().amount, 1);
        for (time, pays, late) in [
            (99, false, false),
            (100, true, false),
            (199, true, false),
            (200, true, true),
            (201, true, true),
        ] {
            tx["blockTime"] = json!(time);
            let got = verify(&tx).unwrap();
            assert_eq!(got.is_some(), pays);
            if let Some(got) = got {
                assert_eq!(got.late, late);
            }
        }
        tx["blockTime"] = Value::Null;
        assert_eq!(verify(&tx).unwrap_err(), VerifyError::MissingBlockTime);
        tx.as_object_mut().unwrap().remove("blockTime");
        assert_eq!(verify(&tx).unwrap_err(), VerifyError::MissingBlockTime);
        for time in [json!(-1), json!(1.5), json!(i64::MAX)] {
            tx["blockTime"] = time;
            no_payment(&tx);
        }
        let mut tx = fixture();
        tx["transaction"]["message"]["instructions"][0]["data"] = json!(data(0, true));
        assert!(verify(&tx).unwrap().is_none());
    }
}
