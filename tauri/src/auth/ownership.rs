use serde::{Deserialize, Serialize};

pub const OWNERSHIP_PROTOCOL_VERSION: u8 = 1;
pub const CONTROL_PIPE_NAME: &str = r"\\.\pipe\SelfLearningAgent.OAuth.Control.v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipHandshakeRequest {
    pub protocol: u8,
    pub challenge: String,
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipHandshakeResponse {
    pub protocol: u8,
    pub challenge: String,
    pub generation: u64,
    pub action: OwnershipAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipAction {
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnershipDecision {
    CancelAndRebind,
    FailPortInUse,
}

pub fn validate_ownership_response(
    request: &OwnershipHandshakeRequest,
    response: &OwnershipHandshakeResponse,
    server_image_path: &str,
    current_exe_path: &str,
) -> OwnershipDecision {
    let protocol_ok = request.protocol == OWNERSHIP_PROTOCOL_VERSION
        && response.protocol == OWNERSHIP_PROTOCOL_VERSION;
    let response_ok = response.challenge == request.challenge
        && response.generation == request.generation
        && response.action == OwnershipAction::Cancel;
    let process_ok = same_executable_path(server_image_path, current_exe_path);

    if protocol_ok && response_ok && process_ok {
        OwnershipDecision::CancelAndRebind
    } else {
        OwnershipDecision::FailPortInUse
    }
}

fn same_executable_path(left: &str, right: &str) -> bool {
    normalize_exe_path(left) == normalize_exe_path(right)
}

fn normalize_exe_path(path: &str) -> String {
    path.replace('/', "\\").to_lowercase()
}

#[cfg(not(windows))]
pub fn try_reclaim_existing_listener(_generation: u64) -> OwnershipDecision {
    OwnershipDecision::FailPortInUse
}

#[cfg(windows)]
pub fn try_reclaim_existing_listener(generation: u64) -> OwnershipDecision {
    windows_impl::try_reclaim_existing_listener(generation)
}

#[cfg(windows)]
mod windows_impl {
    use super::{
        validate_ownership_response, OwnershipDecision, OwnershipHandshakeRequest,
        OwnershipHandshakeResponse, CONTROL_PIPE_NAME, OWNERSHIP_PROTOCOL_VERSION,
    };
    use base64::Engine;
    use rand::{rngs::OsRng, RngCore};
    use std::ffi::c_void;
    use std::fs::OpenOptions;
    use std::io::{BufRead, BufReader, Write};
    use std::os::windows::io::AsRawHandle;
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    pub fn try_reclaim_existing_listener(generation: u64) -> OwnershipDecision {
        let Ok(mut pipe) = OpenOptions::new()
            .read(true)
            .write(true)
            .open(CONTROL_PIPE_NAME)
        else {
            return OwnershipDecision::FailPortInUse;
        };

        let request = OwnershipHandshakeRequest {
            protocol: OWNERSHIP_PROTOCOL_VERSION,
            challenge: random_challenge(),
            generation,
        };
        let Ok(payload) = serde_json::to_vec(&request) else {
            return OwnershipDecision::FailPortInUse;
        };
        if pipe.write_all(&payload).is_err() || pipe.write_all(b"\n").is_err() {
            return OwnershipDecision::FailPortInUse;
        }

        let Some(server_image) = named_pipe_server_image_path(&pipe) else {
            return OwnershipDecision::FailPortInUse;
        };

        let mut line = String::new();
        if BufReader::new(&pipe).read_line(&mut line).is_err() {
            return OwnershipDecision::FailPortInUse;
        }
        let Ok(response) = serde_json::from_str::<OwnershipHandshakeResponse>(&line) else {
            return OwnershipDecision::FailPortInUse;
        };
        let Ok(current_exe) = std::env::current_exe() else {
            return OwnershipDecision::FailPortInUse;
        };
        let Ok(current_exe) = current_exe.canonicalize() else {
            return OwnershipDecision::FailPortInUse;
        };

        validate_ownership_response(
            &request,
            &response,
            &server_image,
            &current_exe.to_string_lossy(),
        )
    }

    fn named_pipe_server_image_path(pipe: &std::fs::File) -> Option<String> {
        unsafe {
            let pipe_handle = HANDLE(pipe.as_raw_handle() as *mut c_void);
            let mut pid = 0_u32;
            GetNamedPipeServerProcessId(pipe_handle, &mut pid).ok()?;

            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buffer = vec![0_u16; 32768];
            let mut len = buffer.len() as u32;
            let result = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut len,
            );
            let _ = CloseHandle(process);
            result.ok()?;
            buffer.truncate(len as usize);

            let raw_path = String::from_utf16_lossy(&buffer);
            std::path::PathBuf::from(raw_path)
                .canonicalize()
                .ok()
                .map(|path| path.to_string_lossy().to_string())
        }
    }

    fn random_challenge() -> String {
        let mut bytes = [0_u8; 32];
        OsRng.fill_bytes(&mut bytes);
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_handshake_accepts_matching_protocol_challenge_generation_and_image() {
        let request = OwnershipHandshakeRequest {
            protocol: OWNERSHIP_PROTOCOL_VERSION,
            challenge: "challenge-1".to_string(),
            generation: 7,
        };
        let response = OwnershipHandshakeResponse {
            protocol: OWNERSHIP_PROTOCOL_VERSION,
            challenge: "challenge-1".to_string(),
            generation: 7,
            action: OwnershipAction::Cancel,
        };

        assert_eq!(
            validate_ownership_response(
                &request,
                &response,
                r"C:\Apps\SelfLearningAgent.exe",
                r"c:\apps\selflearningagent.exe"
            ),
            OwnershipDecision::CancelAndRebind
        );
    }

    #[test]
    fn ownership_handshake_rejects_mismatched_process_identity() {
        let request = OwnershipHandshakeRequest {
            protocol: OWNERSHIP_PROTOCOL_VERSION,
            challenge: "challenge-1".to_string(),
            generation: 7,
        };
        let response = OwnershipHandshakeResponse {
            protocol: OWNERSHIP_PROTOCOL_VERSION,
            challenge: "challenge-1".to_string(),
            generation: 7,
            action: OwnershipAction::Cancel,
        };

        assert_eq!(
            validate_ownership_response(
                &request,
                &response,
                r"C:\Other\not-this-app.exe",
                r"C:\Apps\SelfLearningAgent.exe"
            ),
            OwnershipDecision::FailPortInUse
        );
    }

    #[test]
    fn ownership_handshake_rejects_challenge_echo_without_generation_match() {
        let request = OwnershipHandshakeRequest {
            protocol: OWNERSHIP_PROTOCOL_VERSION,
            challenge: "challenge-1".to_string(),
            generation: 7,
        };
        let response = OwnershipHandshakeResponse {
            protocol: OWNERSHIP_PROTOCOL_VERSION,
            challenge: "challenge-1".to_string(),
            generation: 8,
            action: OwnershipAction::Cancel,
        };

        assert_eq!(
            validate_ownership_response(
                &request,
                &response,
                r"C:\Apps\SelfLearningAgent.exe",
                r"C:\Apps\SelfLearningAgent.exe"
            ),
            OwnershipDecision::FailPortInUse
        );
    }

    #[test]
    fn failed_ownership_has_no_arbitrary_process_termination_action() {
        let request = OwnershipHandshakeRequest {
            protocol: OWNERSHIP_PROTOCOL_VERSION,
            challenge: "challenge-1".to_string(),
            generation: 7,
        };
        let response = OwnershipHandshakeResponse {
            protocol: OWNERSHIP_PROTOCOL_VERSION,
            challenge: "wrong".to_string(),
            generation: 7,
            action: OwnershipAction::Cancel,
        };

        let decision = validate_ownership_response(
            &request,
            &response,
            r"C:\Apps\SelfLearningAgent.exe",
            r"C:\Apps\SelfLearningAgent.exe",
        );

        assert_eq!(decision, OwnershipDecision::FailPortInUse);
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_reclaim_is_explicitly_unavailable() {
        assert_eq!(
            try_reclaim_existing_listener(1),
            OwnershipDecision::FailPortInUse
        );
    }
}
