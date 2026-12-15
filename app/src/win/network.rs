//! Default-gateway MAC addresses (IP Helper, works as a standard user) and route-change
//! notifications.

use std::ffi::c_void;

use teams_ha_link::core::engine::{PlatformError, PlatformEvent};
use teams_ha_link::core::netgate::format_mac;
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIpForwardTable2, GetIpNetTable2, MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2,
    MIB_IPNET_TABLE2, MIB_NOTIFICATION_TYPE, NotifyRouteChange2,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_INET};

use super::util::map_win32;

/// Comparable form of an address.
fn addr_key(a: &SOCKADDR_INET) -> Option<Vec<u8>> {
    // SAFETY: the family field is valid for every variant of the union; we only read the
    // variant it names.
    unsafe {
        match a.si_family {
            f if f == AF_INET => Some(a.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes().to_vec()),
            f if f == AF_INET6 => Some(a.Ipv6.sin6_addr.u.Byte.to_vec()),
            _ => None,
        }
    }
}

fn is_unspecified(key: &[u8]) -> bool {
    key.iter().all(|b| *b == 0)
}

/// MAC addresses of all default-route next hops that are in the neighbour table.
pub fn gateway_macs() -> Result<Vec<String>, PlatformError> {
    let mut routes: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    let mut neigh: *mut MIB_IPNET_TABLE2 = std::ptr::null_mut();
    // SAFETY: the tables are allocated by the API, only read within their reported sizes and
    // freed with FreeMibTable.
    unsafe {
        let rc = GetIpForwardTable2(AF_UNSPEC, &mut routes);
        if rc != ERROR_SUCCESS {
            return Err(map_win32(rc));
        }
        let rc = GetIpNetTable2(AF_UNSPEC, &mut neigh);
        if rc != ERROR_SUCCESS {
            FreeMibTable(routes as *const c_void);
            return Err(map_win32(rc));
        }
        let rt =
            std::slice::from_raw_parts((*routes).Table.as_ptr(), (*routes).NumEntries as usize);
        let nt = std::slice::from_raw_parts((*neigh).Table.as_ptr(), (*neigh).NumEntries as usize);
        let mut out = Vec::new();
        for r in rt {
            if r.DestinationPrefix.PrefixLength != 0 {
                continue;
            }
            let Some(hop) = addr_key(&r.NextHop) else {
                continue;
            };
            if is_unspecified(&hop) {
                // On-link default route (typical for VPN adapters): no gateway MAC.
                continue;
            }
            for n in nt {
                if n.InterfaceIndex == r.InterfaceIndex
                    && addr_key(&n.Address).as_deref() == Some(hop.as_slice())
                    && n.PhysicalAddressLength == 6
                    && let Some(m) = format_mac(&n.PhysicalAddress[..6])
                    && !out.contains(&m)
                {
                    out.push(m);
                }
            }
        }
        FreeMibTable(routes as *const c_void);
        FreeMibTable(neigh as *const c_void);
        Ok(out)
    }
}

unsafe extern "system" fn on_route_change(
    ctx: *const c_void,
    _row: *const MIB_IPFORWARD_ROW2,
    _kind: MIB_NOTIFICATION_TYPE,
) {
    if ctx.is_null() {
        return;
    }
    // SAFETY: `ctx` is the leaked `UnboundedSender` registered in `watch_routes`; it is never
    // freed while the notification is registered (for the life of the process).
    let tx = unsafe { &*(ctx.cast::<UnboundedSender<PlatformEvent>>()) };
    let _ = tx.send(PlatformEvent::NetworkChanged);
}

/// Registers for route changes for the lifetime of the process.
pub fn watch_routes(tx: UnboundedSender<PlatformEvent>) -> Result<(), PlatformError> {
    let ctx: &'static UnboundedSender<PlatformEvent> = Box::leak(Box::new(tx));
    let mut handle = HANDLE::default();
    // SAFETY: the callback and its context stay valid for the life of the process.
    let rc = unsafe {
        NotifyRouteChange2(
            AF_UNSPEC,
            Some(on_route_change),
            (ctx as *const UnboundedSender<PlatformEvent>).cast(),
            false,
            &mut handle,
        )
    };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(map_win32(rc))
    }
}
