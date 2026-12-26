//! 只检查本实例的端口和用户输入的候选。检查不预留端口，提交仍由监督器复核。
use crate::gateway::{desktop_port_reserved, TEST_INSTANCE_PORT};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeError {
    Occupied,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listener {
    pub name: Option<String>,
    pub process: String,
    pub pid: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortState {
    Owned,
    Free,
    Occupied {
        owner: Option<Listener>,
        candidate: Option<u16>,
    },
    Unavailable(String),
}

impl PortState {
    pub fn message(&self, port: u16) -> String {
        match self {
            Self::Free => format!("{port} 当前可用"),
            Self::Owned => format!("本应用正在使用 {port}"),
            Self::Occupied { owner, candidate } => {
                let reason = owner
                    .as_ref()
                    .map(|o| {
                        format!(
                            "{port} 已被 {} 占用",
                            o.name.as_deref().unwrap_or(&o.process)
                        )
                    })
                    .unwrap_or_else(|| format!("{port} 已被占用，无法确认程序"));
                match candidate {
                    Some(next) => format!("{reason}。推荐使用 {next}"),
                    None => format!("{reason}。附近未找到空闲端口，请手动输入其他端口"),
                }
            }
            Self::Unavailable(reason) => reason.clone(),
        }
    }

    pub fn candidate(&self) -> Option<u16> {
        if let Self::Occupied { candidate, .. } = self {
            *candidate
        } else {
            None
        }
    }
}

pub trait PortProbe: Send + Sync {
    fn check(&self, port: u16) -> Result<(), ProbeError>;
    fn owner(&self, _port: u16) -> Option<Listener> {
        None
    }
}

pub struct GatewayPortProbe;
impl PortProbe for GatewayPortProbe {
    fn check(&self, port: u16) -> Result<(), ProbeError> {
        crate::gateway::try_bind_port(port).map_err(|error| match error.kind() {
            std::io::ErrorKind::AddrInUse => ProbeError::Occupied,
            _ => ProbeError::Failed(format!("无法检查端口 {port}，{error}")),
        })
    }
    #[cfg(windows)]
    fn owner(&self, port: u16) -> Option<Listener> {
        windows_owner::identify(port)
    }
}

/// 归属取自当前监督器的已确认实例，不能通过相同端口号推断。
pub fn check_port(port: u16, current: u16, confirmed: bool, probe: &dyn PortProbe) -> PortState {
    if desktop_port_reserved(port) {
        return PortState::Unavailable(format!("{port} 是保留端口，请使用其他端口"));
    }
    match probe.check(port) {
        Ok(()) => PortState::Free,
        Err(ProbeError::Failed(reason)) => PortState::Unavailable(reason),
        Err(ProbeError::Occupied) if port == current && confirmed => PortState::Owned,
        Err(ProbeError::Occupied) => {
            let owner = probe.owner(port);
            let candidate = (port.saturating_add(1)..=u16::MAX)
                .chain((1..port).rev())
                .filter(|&p| {
                    p != port
                        && p != current
                        && p != TEST_INSTANCE_PORT
                        && !desktop_port_reserved(p)
                })
                .take(10)
                .find(|&p| probe.check(p).is_ok());
            PortState::Occupied { owner, candidate }
        }
    }
}

#[cfg(windows)]
mod windows_owner {
    use super::Listener;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows::core::PWSTR;
    use windows::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
        },
        Networking::WinSock::AF_INET,
        System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    };

    fn listener_pid(port: u16) -> Option<u32> {
        let mut bytes = 0;
        // SAFETY: 第一次只查询所需字节数，第二次写入按 DWORD 对齐且足够大的缓冲区。
        let read = |ptr, size: &mut u32| unsafe {
            GetExtendedTcpTable(
                ptr,
                size,
                false,
                u32::from(AF_INET.0),
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if read(None, &mut bytes) != ERROR_INSUFFICIENT_BUFFER.0 {
            return None;
        }
        let mut buf = vec![0u32; (bytes as usize).div_ceil(4)];
        if read(Some(buf.as_mut_ptr().cast()), &mut bytes) != NO_ERROR.0 {
            return None;
        }
        let (&count, table) = buf.split_first()?;
        let n = count as usize;
        if n > table.len() / (std::mem::size_of::<MIB_TCPROW_OWNER_PID>() / 4) {
            return None;
        }
        // SAFETY: MIB_TCPROW_OWNER_PID 由连续的 DWORD 组成，行数已按实际缓冲容量检查。
        let rows =
            unsafe { std::slice::from_raw_parts(table.as_ptr().cast::<MIB_TCPROW_OWNER_PID>(), n) };
        unique_listener(port, rows)
    }

    fn unique_listener(port: u16, rows: &[MIB_TCPROW_OWNER_PID]) -> Option<u32> {
        let mut pid = None;
        for r in rows {
            if u16::from_be(r.dwLocalPort as u16) != port
                || !matches!(r.dwLocalAddr.to_ne_bytes(), [127, 0, 0, 1] | [0, 0, 0, 0])
            {
                continue;
            }
            if pid.is_some_and(|old| old != r.dwOwningPid) {
                return None;
            }
            pid = Some(r.dwOwningPid);
        }
        pid
    }

    #[test]
    fn listener_identity_requires_unique_local_ipv4_ownership() {
        let row = |addr: [u8; 4], port: u16, pid: u32| MIB_TCPROW_OWNER_PID {
            dwLocalAddr: u32::from_ne_bytes(addr),
            dwLocalPort: port.to_be() as u32,
            dwOwningPid: pid,
            ..Default::default()
        };
        let specific = row([127, 0, 0, 1], 8000, 42);
        let any = row([0, 0, 0, 0], 8000, 42);
        let another = row([0, 0, 0, 0], 8000, 87);
        let unrelated = [row([10, 0, 0, 5], 8000, 7), row([127, 0, 0, 1], 8001, 8)];
        assert_eq!(unique_listener(8000, &unrelated), None);
        assert_eq!(
            unique_listener(8000, &[unrelated[0], specific, any]),
            Some(42)
        );
        assert_eq!(unique_listener(8000, &[specific, another]), None);
        assert_eq!(unique_listener(8000, &[another, specific]), None);
    }

    /// FileDescription 是文件自报的显示名，不能用于推断实例归属。
    fn description(path: &str) -> Option<String> {
        use std::ptr::null_mut;
        use windows::{
            core::PCWSTR,
            Win32::Storage::FileSystem::{
                GetDriveTypeW, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
            },
        };
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
        let path = wide(path);
        if path.get(1) != Some(&(b':' as u16)) {
            return None;
        }
        let drive = [path[0], path[1], b'\\' as u16, 0];
        // SAFETY: 单独查询本机固定磁盘的只读版本信息。所有字符串以 NUL 结尾。
        unsafe {
            if GetDriveTypeW(PCWSTR(drive.as_ptr())) != 3 {
                return None;
            }
            let file = PCWSTR(path.as_ptr());
            let bytes = GetFileVersionInfoSizeW(file, None);
            if !(1..=1024 * 1024).contains(&bytes) {
                return None;
            }
            let mut data = vec![0u32; (bytes as usize).div_ceil(4)];
            GetFileVersionInfoW(file, None, bytes, data.as_mut_ptr().cast()).ok()?;
            let mut ptr = null_mut();
            let mut len = 0;
            let trans = wide(r"\VarFileInfo\Translation");
            if !VerQueryValueW(
                data.as_ptr().cast(),
                PCWSTR(trans.as_ptr()),
                &mut ptr,
                &mut len,
            )
            .as_bool()
                || ptr.is_null()
                || len < 4
            {
                return None;
            }
            let pair = std::ptr::read_unaligned(ptr.cast::<[u16; 2]>());
            let key = wide(&format!(
                r"\StringFileInfo\{:04x}{:04x}\FileDescription",
                pair[0], pair[1]
            ));
            if !VerQueryValueW(
                data.as_ptr().cast(),
                PCWSTR(key.as_ptr()),
                &mut ptr,
                &mut len,
            )
            .as_bool()
                || ptr.is_null()
                || !(2..=100).contains(&len)
            {
                return None;
            }
            // VerQueryValueW returns a wide string inside the live version block.
            let text =
                String::from_utf16(std::slice::from_raw_parts(ptr.cast::<u16>(), len as usize))
                    .ok()?;
            let name = text.trim_end_matches('\0').trim();
            (!name.is_empty()
                && !name.contains(['\\', '/', ':'])
                && !name.chars().any(char::is_control))
            .then(|| name.to_owned())
        }
    }
    pub(super) fn identify(port: u16) -> Option<Listener> {
        let pid = listener_pid(port)?;
        let mut buffer = vec![0u16; 32768];
        let mut size = buffer.len() as u32;
        // SAFETY: 仅申请有限查询权限，OwnedHandle 唯一持有并释放句柄。
        let _handle = unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let handle = OwnedHandle::from_raw_handle(h.0);
            QueryFullProcessImageNameW(
                h,
                PROCESS_NAME_FORMAT(0),
                PWSTR(buffer.as_mut_ptr()),
                &mut size,
            )
            .ok()?;
            handle
        };
        let path = String::from_utf16(buffer.get(..size as usize)?).ok()?;
        let process = std::path::Path::new(&path)
            .file_name()?
            .to_str()?
            .to_owned();
        let name = description(&path);
        // 进程退出或占用者已变时不要把旧名称当成当前程序。
        (listener_pid(port) == Some(pid)).then_some(Listener { name, process, pid })
    }
}
