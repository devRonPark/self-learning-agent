use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::atomic::{compiler_fence, Ordering};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CredentialSlot {
    A,
    B,
    Pending,
    Backup,
}

impl CredentialSlot {
    pub fn target_name(self) -> &'static str {
        match self {
            CredentialSlot::A => "SelfLearningAgent/ChatGPT/Codex/a",
            CredentialSlot::B => "SelfLearningAgent/ChatGPT/Codex/b",
            CredentialSlot::Pending => "SelfLearningAgent/ChatGPT/Codex/pending",
            CredentialSlot::Backup => "SelfLearningAgent/ChatGPT/Codex/backup",
        }
    }

    #[cfg(test)]
    fn label(self) -> &'static str {
        match self {
            CredentialSlot::A => "a",
            CredentialSlot::B => "b",
            CredentialSlot::Pending => "pending",
            CredentialSlot::Backup => "backup",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialRecord {
    #[serde(default = "default_provider_type")]
    pub provider_type: String,
    pub generation: u64,
    pub access_token: String,
    pub refresh_token: String,
    pub account_id: String,
    pub expires_at_unix_seconds: i64,
}

impl CredentialRecord {
    pub fn new(
        generation: u64,
        access_token: String,
        refresh_token: String,
        account_id: String,
        expires_at_unix_seconds: i64,
    ) -> Result<Self, CredentialStoreError> {
        let record = Self {
            provider_type: default_provider_type(),
            generation,
            access_token,
            refresh_token,
            account_id,
            expires_at_unix_seconds,
        };
        record.validate()?;
        Ok(record)
    }

    pub fn for_provider(
        provider_type: String,
        generation: u64,
        access_token: String,
        refresh_token: String,
        account_id: String,
        expires_at_unix_seconds: i64,
    ) -> Result<Self, CredentialStoreError> {
        let record = Self {
            provider_type,
            generation,
            access_token,
            refresh_token,
            account_id,
            expires_at_unix_seconds,
        };
        record.validate()?;
        Ok(record)
    }

    pub fn to_canonical_json_bytes(&self) -> Result<Vec<u8>, CredentialStoreError> {
        self.validate()?;
        serde_json::to_vec(self).map_err(|_| CredentialStoreError::Corrupt)
    }

    pub fn from_canonical_json_bytes(bytes: &[u8]) -> Result<Self, CredentialStoreError> {
        let record: Self =
            serde_json::from_slice(bytes).map_err(|_| CredentialStoreError::Corrupt)?;
        record.validate()?;
        let canonical = record.to_canonical_json_bytes()?;
        if canonical != bytes {
            return Err(CredentialStoreError::Corrupt);
        }
        Ok(record)
    }

    fn validate(&self) -> Result<(), CredentialStoreError> {
        if self.provider_type != "chatgpt"
            || self.generation == 0
            || self.access_token.is_empty()
            || self.refresh_token.is_empty()
            || self.account_id.is_empty()
            || self.expires_at_unix_seconds <= 0
        {
            return Err(CredentialStoreError::Corrupt);
        }
        Ok(())
    }
}

fn default_provider_type() -> String {
    "chatgpt".to_string()
}

#[derive(Debug, Eq, PartialEq)]
pub enum CredentialStoreError {
    Corrupt,
    ReadFailed,
    WriteFailed,
    DeleteFailed { credential_may_remain: bool },
    UnsupportedPlatform,
}

impl CredentialStoreError {
    pub fn code(&self) -> &'static str {
        match self {
            CredentialStoreError::Corrupt => "credential_store_corrupt",
            CredentialStoreError::ReadFailed => "credential_read_failed",
            CredentialStoreError::WriteFailed => "credential_write_failed",
            CredentialStoreError::DeleteFailed { .. } => "credential_delete_failed",
            CredentialStoreError::UnsupportedPlatform => "credential_store_unsupported",
        }
    }

    pub fn credential_may_remain(&self) -> bool {
        matches!(
            self,
            CredentialStoreError::DeleteFailed {
                credential_may_remain: true
            }
        )
    }
}

impl fmt::Display for CredentialStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())?;
        if self.credential_may_remain() {
            f.write_str(": credential may remain in the OS credential store")?;
        }
        Ok(())
    }
}

impl std::error::Error for CredentialStoreError {}

pub trait CredentialBackend {
    fn read(&self, slot: CredentialSlot) -> Result<Option<Vec<u8>>, CredentialStoreError>;
    fn write(&self, slot: CredentialSlot, secret: &[u8]) -> Result<(), CredentialStoreError>;
    fn delete(&self, slot: CredentialSlot) -> Result<(), CredentialStoreError>;
}

pub struct CredentialStore<B> {
    backend: B,
}

impl<B: CredentialBackend> CredentialStore<B> {
    pub fn new(backend: B) -> Self {
        Self { backend }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn current(&self) -> Result<Option<CredentialRecord>, CredentialStoreError> {
        Ok(self
            .select_current(self.load_slots()?)?
            .map(|selected| selected.record))
    }

    pub fn store(&self, record: CredentialRecord) -> Result<(), CredentialStoreError> {
        record.validate()?;

        let slots = self.load_slots()?;
        let current = self.select_current(slots.clone())?;
        if let Some(selected) = &current {
            if record.generation <= selected.record.generation {
                return Err(CredentialStoreError::Corrupt);
            }
        }

        let target = inactive_slot(&slots);
        let mut expected = record.to_canonical_json_bytes()?;

        let result = (|| {
            self.backend.write(target, &expected)?;

            let mut read_back = self
                .backend
                .read(target)?
                .ok_or(CredentialStoreError::WriteFailed)?;
            let verified = read_back == expected
                && CredentialRecord::from_canonical_json_bytes(&read_back)? == record;
            zero_bytes(&mut read_back);
            if !verified {
                return Err(CredentialStoreError::WriteFailed);
            }

            if let Some(old) = current {
                if old.slot != target {
                    self.backend.delete(old.slot)?;
                }
            }
            Ok(())
        })();

        if result.is_err() {
            let _ = self.remove_if_matches(target, &expected);
        }
        zero_bytes(&mut expected);
        result
    }

    pub fn logout(&self) -> Result<(), CredentialStoreError> {
        let mut delete_failed = false;
        for slot in [
            CredentialSlot::A,
            CredentialSlot::B,
            CredentialSlot::Pending,
            CredentialSlot::Backup,
        ] {
            if self.backend.delete(slot).is_err() {
                delete_failed = true;
            }
        }

        let mut credential_may_remain = delete_failed;
        for slot in [
            CredentialSlot::A,
            CredentialSlot::B,
            CredentialSlot::Pending,
            CredentialSlot::Backup,
        ] {
            match self.backend.read(slot) {
                Ok(None) => {}
                Ok(Some(mut bytes)) => {
                    zero_bytes(&mut bytes);
                    credential_may_remain = true;
                }
                Err(_) => credential_may_remain = true,
            }
        }

        if credential_may_remain {
            return Err(CredentialStoreError::DeleteFailed {
                credential_may_remain: true,
            });
        }
        Ok(())
    }

    pub fn pending(&self) -> Result<Option<CredentialRecord>, CredentialStoreError> {
        self.read_slot(CredentialSlot::Pending)
            .map(|value| value.map(|slot| slot.record))
    }

    pub fn backup(&self) -> Result<Option<CredentialRecord>, CredentialStoreError> {
        self.read_slot(CredentialSlot::Backup)
            .map(|value| value.map(|slot| slot.record))
    }

    pub fn write_slot(
        &self,
        slot: CredentialSlot,
        record: &CredentialRecord,
    ) -> Result<(), CredentialStoreError> {
        let bytes = record.to_canonical_json_bytes()?;
        self.backend.write(slot, &bytes)?;
        let read_back = self
            .backend
            .read(slot)?
            .ok_or(CredentialStoreError::WriteFailed)?;
        if CredentialRecord::from_canonical_json_bytes(&read_back)? != *record {
            let _ = self.backend.delete(slot);
            return Err(CredentialStoreError::WriteFailed);
        }
        Ok(())
    }

    pub fn delete_slot(&self, slot: CredentialSlot) -> Result<(), CredentialStoreError> {
        self.backend.delete(slot)
    }

    /// Stage a replacement without changing the active credential.
    pub fn stage_pending(&self, record: &CredentialRecord) -> Result<(), CredentialStoreError> {
        self.write_slot(CredentialSlot::Pending, record)
    }

    pub fn backup_active(&self) -> Result<Option<CredentialRecord>, CredentialStoreError> {
        let active = self.current()?;
        if let Some(record) = &active {
            self.write_slot(CredentialSlot::Backup, record)?;
        }
        Ok(active)
    }

    pub fn activate_pending(&self) -> Result<CredentialRecord, CredentialStoreError> {
        let pending = self.pending()?.ok_or(CredentialStoreError::Corrupt)?;
        self.store(pending.clone())?;
        Ok(pending)
    }

    /// Remove replacement markers without touching the active credential slots.
    pub fn discard_replacement(&self) -> Result<(), CredentialStoreError> {
        self.backend.delete(CredentialSlot::Pending)?;
        self.backend.delete(CredentialSlot::Backup)?;
        Ok(())
    }

    pub fn rollback_replacement(&self) -> Result<(), CredentialStoreError> {
        let Some(backup) = self.backup()? else {
            return self.discard_replacement();
        };
        self.backend.delete(CredentialSlot::A)?;
        self.backend.delete(CredentialSlot::B)?;
        self.write_slot(CredentialSlot::A, &backup)?;
        self.backend.delete(CredentialSlot::Pending)?;
        self.backend.delete(CredentialSlot::Backup)?;
        Ok(())
    }

    pub fn finish_replacement(&self) -> Result<(), CredentialStoreError> {
        self.backend.delete(CredentialSlot::Pending)?;
        self.backend.delete(CredentialSlot::Backup)?;
        Ok(())
    }

    /// Recover an interrupted replacement before any credential is used.
    /// A matching metadata account means promotion completed; every other
    /// case restores the backed-up active record.
    pub fn recover_replacement(
        &self,
        metadata_account_id: Option<&str>,
    ) -> Result<(), CredentialStoreError> {
        let Some(backup) = self.backup()? else {
            let _ = self.delete_slot(CredentialSlot::Pending);
            return Ok(());
        };
        let active = self.current()?;
        if active
            .as_ref()
            .and_then(|record| metadata_account_id.map(|id| id == record.account_id))
            == Some(true)
        {
            return self.finish_replacement();
        }
        let _ = backup;
        self.rollback_replacement()
    }

    fn load_slots(&self) -> Result<SlotRecords, CredentialStoreError> {
        Ok(SlotRecords {
            a: self.read_slot(CredentialSlot::A)?,
            b: self.read_slot(CredentialSlot::B)?,
        })
    }

    fn read_slot(&self, slot: CredentialSlot) -> Result<Option<SlotRecord>, CredentialStoreError> {
        let Some(mut raw) = self.backend.read(slot)? else {
            return Ok(None);
        };
        let parsed = CredentialRecord::from_canonical_json_bytes(&raw)
            .map(|record| SlotRecord { slot, record });
        zero_bytes(&mut raw);
        parsed.map(Some)
    }

    fn remove_if_matches(
        &self,
        slot: CredentialSlot,
        expected: &[u8],
    ) -> Result<(), CredentialStoreError> {
        let Some(mut raw) = self.backend.read(slot)? else {
            return Ok(());
        };
        let matches = raw == expected;
        zero_bytes(&mut raw);
        if matches {
            self.backend.delete(slot)?;
        }
        Ok(())
    }

    fn select_current(
        &self,
        slots: SlotRecords,
    ) -> Result<Option<SlotRecord>, CredentialStoreError> {
        match (slots.a, slots.b) {
            (None, None) => Ok(None),
            (Some(record), None) | (None, Some(record)) => Ok(Some(record)),
            (Some(a), Some(b)) => {
                if a.record.generation == b.record.generation {
                    if a.record == b.record {
                        return Ok(Some(a));
                    }
                    return Err(CredentialStoreError::Corrupt);
                }
                if a.record.generation > b.record.generation {
                    Ok(Some(a))
                } else {
                    Ok(Some(b))
                }
            }
        }
    }
}

#[derive(Clone)]
struct SlotRecord {
    slot: CredentialSlot,
    record: CredentialRecord,
}

#[derive(Clone)]
struct SlotRecords {
    a: Option<SlotRecord>,
    b: Option<SlotRecord>,
}

fn inactive_slot(slots: &SlotRecords) -> CredentialSlot {
    match (&slots.a, &slots.b) {
        (None, _) => CredentialSlot::A,
        (Some(_), None) => CredentialSlot::B,
        (Some(a), Some(b)) if a.record.generation >= b.record.generation => CredentialSlot::B,
        (Some(_), Some(_)) => CredentialSlot::A,
    }
}

fn zero_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

pub struct WindowsCredentialManager;

#[cfg(not(windows))]
impl CredentialBackend for WindowsCredentialManager {
    fn read(&self, _slot: CredentialSlot) -> Result<Option<Vec<u8>>, CredentialStoreError> {
        Err(CredentialStoreError::UnsupportedPlatform)
    }

    fn write(&self, _slot: CredentialSlot, _secret: &[u8]) -> Result<(), CredentialStoreError> {
        Err(CredentialStoreError::UnsupportedPlatform)
    }

    fn delete(&self, _slot: CredentialSlot) -> Result<(), CredentialStoreError> {
        Err(CredentialStoreError::UnsupportedPlatform)
    }
}

#[cfg(windows)]
impl CredentialBackend for WindowsCredentialManager {
    fn read(&self, slot: CredentialSlot) -> Result<Option<Vec<u8>>, CredentialStoreError> {
        windows_credential_manager::read(slot)
    }

    fn write(&self, slot: CredentialSlot, secret: &[u8]) -> Result<(), CredentialStoreError> {
        windows_credential_manager::write(slot, secret)
    }

    fn delete(&self, slot: CredentialSlot) -> Result<(), CredentialStoreError> {
        windows_credential_manager::delete(slot)
    }
}

#[cfg(windows)]
mod windows_credential_manager {
    use super::{zero_bytes, CredentialSlot, CredentialStoreError};
    use std::ffi::OsStr;
    use std::iter::once;
    use std::os::raw::{c_uchar, c_ulong, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    const CRED_TYPE_GENERIC: c_ulong = 1;
    const CRED_PERSIST_LOCAL_MACHINE: c_ulong = 2;
    const ERROR_NOT_FOUND: c_ulong = 1168;

    #[repr(C)]
    struct FileTime {
        low_date_time: c_ulong,
        high_date_time: c_ulong,
    }

    #[repr(C)]
    struct CredentialAttributeW {
        keyword: *mut u16,
        flags: c_ulong,
        value_size: c_ulong,
        value: *mut c_uchar,
    }

    #[repr(C)]
    struct CredentialW {
        flags: c_ulong,
        credential_type: c_ulong,
        target_name: *mut u16,
        comment: *mut u16,
        last_written: FileTime,
        credential_blob_size: c_ulong,
        credential_blob: *mut c_uchar,
        persist: c_ulong,
        attribute_count: c_ulong,
        attributes: *mut CredentialAttributeW,
        target_alias: *mut u16,
        user_name: *mut u16,
    }

    #[link(name = "Advapi32")]
    extern "system" {
        fn CredReadW(
            target_name: *const u16,
            credential_type: c_ulong,
            flags: c_ulong,
            credential: *mut *mut CredentialW,
        ) -> i32;
        fn CredWriteW(credential: *const CredentialW, flags: c_ulong) -> i32;
        fn CredDeleteW(target_name: *const u16, credential_type: c_ulong, flags: c_ulong) -> i32;
        fn CredFree(buffer: *mut c_void);
    }

    #[link(name = "Kernel32")]
    extern "system" {
        fn GetLastError() -> c_ulong;
    }

    pub fn read(slot: CredentialSlot) -> Result<Option<Vec<u8>>, CredentialStoreError> {
        let target_name = wide(slot.target_name());
        let mut credential: *mut CredentialW = ptr::null_mut();
        let ok = unsafe { CredReadW(target_name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
        if ok == 0 {
            let error = unsafe { GetLastError() };
            if error == ERROR_NOT_FOUND {
                return Ok(None);
            }
            return Err(CredentialStoreError::ReadFailed);
        }
        if credential.is_null() {
            return Err(CredentialStoreError::ReadFailed);
        }

        let bytes = unsafe {
            let credential_ref = &*credential;
            let bytes = if credential_ref.credential_blob_size == 0 {
                Vec::new()
            } else {
                let blob = std::slice::from_raw_parts(
                    credential_ref.credential_blob,
                    credential_ref.credential_blob_size as usize,
                );
                blob.to_vec()
            };
            CredFree(credential.cast());
            bytes
        };
        Ok(Some(bytes))
    }

    pub fn write(slot: CredentialSlot, secret: &[u8]) -> Result<(), CredentialStoreError> {
        let mut target_name = wide(slot.target_name());
        let mut user_name = wide("SelfLearningAgent");
        let mut secret_copy = secret.to_vec();
        let credential = CredentialW {
            flags: 0,
            credential_type: CRED_TYPE_GENERIC,
            target_name: target_name.as_mut_ptr(),
            comment: ptr::null_mut(),
            last_written: FileTime {
                low_date_time: 0,
                high_date_time: 0,
            },
            credential_blob_size: secret_copy.len() as c_ulong,
            credential_blob: secret_copy.as_mut_ptr(),
            persist: CRED_PERSIST_LOCAL_MACHINE,
            attribute_count: 0,
            attributes: ptr::null_mut(),
            target_alias: ptr::null_mut(),
            user_name: user_name.as_mut_ptr(),
        };

        let ok = unsafe { CredWriteW(&credential, 0) };
        zero_bytes(&mut secret_copy);
        if ok == 0 {
            return Err(CredentialStoreError::WriteFailed);
        }
        Ok(())
    }

    pub fn delete(slot: CredentialSlot) -> Result<(), CredentialStoreError> {
        let target_name = wide(slot.target_name());
        let ok = unsafe { CredDeleteW(target_name.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            let error = unsafe { GetLastError() };
            if error == ERROR_NOT_FOUND {
                return Ok(());
            }
            return Err(CredentialStoreError::DeleteFailed {
                credential_may_remain: true,
            });
        }
        Ok(())
    }

    fn wide(value: &str) -> Vec<u16> {
        OsStr::new(value).encode_wide().chain(once(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeCredentialBackend {
        slots: Mutex<HashMap<CredentialSlot, Vec<u8>>>,
        fail_reads: Mutex<HashSet<CredentialSlot>>,
        fail_writes: Mutex<HashSet<CredentialSlot>>,
        fail_deletes: Mutex<HashSet<CredentialSlot>>,
        operations: Mutex<Vec<String>>,
    }

    impl FakeCredentialBackend {
        fn put_raw(&mut self, slot: CredentialSlot, bytes: Vec<u8>) {
            self.slots.lock().unwrap().insert(slot, bytes);
        }

        fn read_raw(&self, slot: CredentialSlot) -> Result<Option<Vec<u8>>, CredentialStoreError> {
            Ok(self.slots.lock().unwrap().get(&slot).cloned())
        }

        fn fail_next_read(&mut self, slot: CredentialSlot) {
            self.fail_reads.lock().unwrap().insert(slot);
        }

        fn fail_next_write(&mut self, slot: CredentialSlot) {
            self.fail_writes.lock().unwrap().insert(slot);
        }

        fn fail_next_delete(&mut self, slot: CredentialSlot) {
            self.fail_deletes.lock().unwrap().insert(slot);
        }

        fn operations(&self) -> Vec<String> {
            self.operations.lock().unwrap().clone()
        }

        fn record_operation(&self, operation: &str, slot: CredentialSlot) {
            self.operations
                .lock()
                .unwrap()
                .push(format!("{}:{}", operation, slot.label()));
        }
    }

    impl CredentialBackend for FakeCredentialBackend {
        fn read(&self, slot: CredentialSlot) -> Result<Option<Vec<u8>>, CredentialStoreError> {
            self.record_operation("read", slot);
            if self.fail_reads.lock().unwrap().remove(&slot) {
                return Err(CredentialStoreError::ReadFailed);
            }
            self.read_raw(slot)
        }

        fn write(&self, slot: CredentialSlot, secret: &[u8]) -> Result<(), CredentialStoreError> {
            self.record_operation("write", slot);
            if self.fail_writes.lock().unwrap().remove(&slot) {
                return Err(CredentialStoreError::WriteFailed);
            }
            self.slots.lock().unwrap().insert(slot, secret.to_vec());
            Ok(())
        }

        fn delete(&self, slot: CredentialSlot) -> Result<(), CredentialStoreError> {
            self.record_operation("delete", slot);
            if self.fail_deletes.lock().unwrap().remove(&slot) {
                return Err(CredentialStoreError::DeleteFailed {
                    credential_may_remain: true,
                });
            }
            self.slots.lock().unwrap().remove(&slot);
            Ok(())
        }
    }

    fn record(generation: u64, access: &str, refresh: &str) -> CredentialRecord {
        CredentialRecord::new(
            generation,
            access.to_string(),
            refresh.to_string(),
            "acct_123".to_string(),
            1_800_000_000,
        )
        .expect("valid test record")
    }

    #[test]
    fn serializes_canonical_json_without_forbidden_oauth_fields() {
        let json = record(7, "access_secret", "refresh_secret")
            .to_canonical_json_bytes()
            .expect("serializes");

        assert_eq!(
            std::str::from_utf8(&json).expect("utf-8"),
            r#"{"provider_type":"chatgpt","generation":7,"access_token":"access_secret","refresh_token":"refresh_secret","account_id":"acct_123","expires_at_unix_seconds":1800000000}"#
        );
        assert!(!std::str::from_utf8(&json).unwrap().contains("id_token"));
        assert!(!std::str::from_utf8(&json)
            .unwrap()
            .contains("authorization_code"));
    }

    #[test]
    fn round_trips_through_fake_backend() {
        let store = CredentialStore::new(FakeCredentialBackend::default());

        store
            .store(record(1, "access_a", "refresh_a"))
            .expect("store");

        assert_eq!(
            store.current().expect("read"),
            Some(record(1, "access_a", "refresh_a"))
        );
    }

    #[test]
    fn selects_highest_generation_from_both_slots() {
        let mut backend = FakeCredentialBackend::default();
        backend.put_raw(
            CredentialSlot::A,
            record(1, "old_access", "old_refresh")
                .to_canonical_json_bytes()
                .unwrap(),
        );
        backend.put_raw(
            CredentialSlot::B,
            record(3, "new_access", "new_refresh")
                .to_canonical_json_bytes()
                .unwrap(),
        );
        let store = CredentialStore::new(backend);

        assert_eq!(
            store.current().expect("read"),
            Some(record(3, "new_access", "new_refresh"))
        );
    }

    #[test]
    fn rotation_writes_and_verifies_inactive_slot_before_deleting_old_slot() {
        let store = CredentialStore::new(FakeCredentialBackend::default());
        store
            .store(record(1, "old_access", "old_refresh"))
            .expect("seed");

        store
            .store(record(2, "new_access", "new_refresh"))
            .expect("rotate");

        assert_eq!(
            store.current().expect("read"),
            Some(record(2, "new_access", "new_refresh"))
        );
        assert_eq!(
            store.backend().operations(),
            vec![
                "read:a".to_string(),
                "read:b".to_string(),
                "write:a".to_string(),
                "read:a".to_string(),
                "read:a".to_string(),
                "read:b".to_string(),
                "write:b".to_string(),
                "read:b".to_string(),
                "delete:a".to_string(),
                "read:a".to_string(),
                "read:b".to_string(),
            ]
        );
    }

    #[test]
    fn failed_rotation_write_preserves_prior_valid_slot() {
        let mut backend = FakeCredentialBackend::default();
        backend.put_raw(
            CredentialSlot::A,
            record(4, "old_access", "old_refresh")
                .to_canonical_json_bytes()
                .unwrap(),
        );
        backend.fail_next_write(CredentialSlot::B);
        let store = CredentialStore::new(backend);

        let error = store
            .store(record(5, "new_access", "new_refresh"))
            .expect_err("write fails");

        assert_eq!(error.code(), "credential_write_failed");
        assert_eq!(
            store.current().expect("old still readable"),
            Some(record(4, "old_access", "old_refresh"))
        );
    }

    #[test]
    fn failed_old_slot_delete_rolls_back_only_the_new_generation() {
        let mut backend = FakeCredentialBackend::default();
        backend.put_raw(
            CredentialSlot::A,
            record(4, "old_access", "old_refresh")
                .to_canonical_json_bytes()
                .unwrap(),
        );
        backend.fail_next_delete(CredentialSlot::A);
        let store = CredentialStore::new(backend);

        let error = store
            .store(record(5, "new_access", "new_refresh"))
            .expect_err("old-slot delete fails");

        assert_eq!(error.code(), "credential_delete_failed");
        assert_eq!(
            store.current().expect("old remains current"),
            Some(record(4, "old_access", "old_refresh"))
        );
        assert_eq!(
            store
                .backend()
                .read_raw(CredentialSlot::B)
                .expect("new slot readable"),
            None
        );
    }

    #[test]
    fn targeted_rollback_does_not_delete_a_replaced_slot() {
        let mut backend = FakeCredentialBackend::default();
        backend.put_raw(
            CredentialSlot::B,
            record(6, "replacement_access", "replacement_refresh")
                .to_canonical_json_bytes()
                .unwrap(),
        );
        let store = CredentialStore::new(backend);
        let mut partial_new = record(5, "new_access", "new_refresh")
            .to_canonical_json_bytes()
            .unwrap();

        store
            .remove_if_matches(CredentialSlot::B, &partial_new)
            .expect("rollback check");
        zero_bytes(&mut partial_new);

        assert_eq!(
            store.current().expect("replacement remains current"),
            Some(record(6, "replacement_access", "replacement_refresh"))
        );
    }

    #[test]
    fn malformed_or_invalid_record_is_typed_corruption() {
        let mut backend = FakeCredentialBackend::default();
        backend.put_raw(CredentialSlot::A, br#"{"generation":1,"access_token":"","refresh_token":"r","account_id":"acct","expires_at_unix_seconds":1}"#.to_vec());
        let store = CredentialStore::new(backend);

        assert_eq!(
            store.current().expect_err("invalid record").code(),
            "credential_store_corrupt"
        );
    }

    #[test]
    fn read_failure_is_typed_store_error() {
        let mut backend = FakeCredentialBackend::default();
        backend.fail_next_read(CredentialSlot::A);
        let store = CredentialStore::new(backend);

        assert_eq!(
            store.current().expect_err("read failure").code(),
            "credential_read_failed"
        );
    }

    #[test]
    fn same_generation_different_records_are_conflict_corruption() {
        let mut backend = FakeCredentialBackend::default();
        backend.put_raw(
            CredentialSlot::A,
            record(9, "access_a", "refresh_a")
                .to_canonical_json_bytes()
                .unwrap(),
        );
        backend.put_raw(
            CredentialSlot::B,
            record(9, "access_b", "refresh_b")
                .to_canonical_json_bytes()
                .unwrap(),
        );
        let store = CredentialStore::new(backend);

        assert_eq!(
            store.current().expect_err("conflict").code(),
            "credential_store_corrupt"
        );
    }

    #[test]
    fn empty_store_is_disconnected() {
        let store = CredentialStore::new(FakeCredentialBackend::default());

        assert_eq!(store.current().expect("empty store"), None);
    }

    #[test]
    fn logout_deletes_and_confirms_both_slots_or_reports_remaining_credential() {
        let mut backend = FakeCredentialBackend::default();
        backend.put_raw(
            CredentialSlot::A,
            record(1, "access_a", "refresh_a")
                .to_canonical_json_bytes()
                .unwrap(),
        );
        backend.put_raw(
            CredentialSlot::B,
            record(2, "access_b", "refresh_b")
                .to_canonical_json_bytes()
                .unwrap(),
        );
        backend.fail_next_delete(CredentialSlot::B);
        let store = CredentialStore::new(backend);

        let error = store.logout().expect_err("delete failure is reported");

        assert_eq!(error.code(), "credential_delete_failed");
        assert!(error.credential_may_remain());
        assert_eq!(
            store.backend().read_raw(CredentialSlot::A).expect("read a"),
            None
        );
        assert!(store
            .backend()
            .read_raw(CredentialSlot::B)
            .expect("read b")
            .is_some());
    }

    #[test]
    fn unknown_id_token_or_authorization_code_fields_are_rejected() {
        for field in ["id_token", "authorization_code"] {
            let payload = format!(
                r#"{{"generation":1,"access_token":"a","refresh_token":"r","account_id":"acct","expires_at_unix_seconds":1,"{}":"must_not_store"}}"#,
                field
            );

            assert_eq!(
                CredentialRecord::from_canonical_json_bytes(payload.as_bytes())
                    .expect_err("forbidden field")
                    .code(),
                "credential_store_corrupt"
            );
        }
    }

    #[test]
    fn pending_backup_replacement_can_be_rolled_back_without_losing_active() {
        let store = CredentialStore::new(FakeCredentialBackend::default());
        store.store(record(1, "old_access", "old_refresh")).unwrap();
        store
            .stage_pending(&record(2, "new_access", "new_refresh"))
            .unwrap();
        store.backup_active().unwrap();
        store.activate_pending().unwrap();
        assert_eq!(store.current().unwrap().unwrap().generation, 2);
        store.rollback_replacement().unwrap();
        assert_eq!(store.current().unwrap().unwrap().generation, 1);
        assert!(store.pending().unwrap().is_none());
        assert!(store.backup().unwrap().is_none());
    }

    #[test]
    fn activation_failure_restores_active_and_removes_replacement_markers() {
        let mut backend = FakeCredentialBackend::default();
        backend.put_raw(
            CredentialSlot::A,
            record(1, "old_access", "old_refresh")
                .to_canonical_json_bytes()
                .unwrap(),
        );
        backend.fail_next_delete(CredentialSlot::A);
        let store = CredentialStore::new(backend);

        store
            .stage_pending(&record(2, "new_access", "new_refresh"))
            .unwrap();
        store.backup_active().unwrap();
        let activation_error = store.activate_pending().expect_err("activation fails");
        assert_eq!(activation_error.code(), "credential_delete_failed");

        store.rollback_replacement().expect("rollback succeeds");
        assert_eq!(store.current().unwrap().unwrap().generation, 1);
        assert!(store.pending().unwrap().is_none());
        assert!(store.backup().unwrap().is_none());
    }

    #[test]
    fn provider_mismatch_is_rejected_even_when_record_is_well_formed() {
        let record = CredentialRecord::for_provider(
            "other".to_string(),
            1,
            "a".to_string(),
            "r".to_string(),
            "acct".to_string(),
            1,
        );
        assert_eq!(record.unwrap_err().code(), "credential_store_corrupt");
    }
}
