//! Default-gateway MAC addresses (IP Helper, works as a standard user) and route-change
//! notifications.

use std::ffi::c_void;

use teams_ha_link::core::engine::{PlatformError, PlatformEvent};
use teams_ha_link::core::netgate::format_mac;
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, WIN32_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIpForwardTable2, GetIpNetTable2, MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2,
    MIB_IPNET_ROW2, MIB_IPNET_TABLE2, MIB_NOTIFICATION_TYPE, NotifyRouteChange2,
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

/// A table returned by the IP Helper API, freed with `FreeMibTable` when dropped, so an early
/// return or a panic frees it too.
struct MibTable<T>(*mut T);

impl<T> MibTable<T> {
    /// Takes the table that a `GetIp*Table2` call reported as `rc`.
    /// On an error the API allocates nothing, so there is nothing to free.
    fn new(rc: WIN32_ERROR, table: *mut T) -> Result<Self, PlatformError> {
        if rc != ERROR_SUCCESS {
            return Err(map_win32(rc));
        }
        if table.is_null() {
            return Err(PlatformError::Other(
                "IP Helper returned no table".to_owned(),
            ));
        }
        Ok(Self(table))
    }
}

impl<T> Drop for MibTable<T> {
    fn drop(&mut self) {
        // SAFETY: a non-null table from a successful GetIp*Table2 call (MibTable::new), freed
        // only here, once.
        unsafe { FreeMibTable(self.0.cast_const().cast::<c_void>()) };
    }
}

/// The rows of a table: the API declares `Table` as `[Row; 1]` but allocates `NumEntries`
/// rows there. The pointer is taken from the whole allocation (`addr_of!` on the field,
/// not `as_ptr()` on the one-element array), so reading all rows stays within its bounds.
///
/// # Safety
/// `rows` points at the `Table` field of a live table from `MibTable::new`, and `count` is
/// that table's `NumEntries`. The slice must not outlive the table.
unsafe fn table_rows<'a, R>(rows: *const R, count: u32) -> &'a [R] {
    let count = count as usize;
    if count == 0 {
        return &[];
    }
    // SAFETY: by the contract above, `count` initialised rows follow `rows` inside the
    // table's allocation, suitably aligned.
    unsafe { std::slice::from_raw_parts(rows, count) }
}

/// MAC addresses of all default-route next hops that are in the neighbour table.
pub fn gateway_macs() -> Result<Vec<String>, PlatformError> {
    let mut routes: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    // SAFETY: writes a table pointer, which MibTable takes over and frees.
    let routes = MibTable::new(
        unsafe { GetIpForwardTable2(AF_UNSPEC, &raw mut routes) },
        routes,
    )?;
    let mut neigh: *mut MIB_IPNET_TABLE2 = std::ptr::null_mut();
    // SAFETY: as above.
    let neigh = MibTable::new(unsafe { GetIpNetTable2(AF_UNSPEC, &raw mut neigh) }, neigh)?;
    // SAFETY: both tables are live and non-null (MibTable::new) and outlive the slices, which
    // are only used in this function.
    let (rt, nt) = unsafe {
        (
            table_rows(
                std::ptr::addr_of!((*routes.0).Table).cast::<MIB_IPFORWARD_ROW2>(),
                (*routes.0).NumEntries,
            ),
            table_rows(
                std::ptr::addr_of!((*neigh.0).Table).cast::<MIB_IPNET_ROW2>(),
                (*neigh.0).NumEntries,
            ),
        )
    };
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
    Ok(out)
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
            u8::from(false),
            &mut handle,
        )
    };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(map_win32(rc))
    }
}
