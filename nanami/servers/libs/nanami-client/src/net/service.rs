use a9n_abi::CapabilityDescriptor;

use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};

use super::constants::{
    NET_SERVICE_REQUEST_CONTROL, NET_SERVICE_REQUEST_DNS_QUERY, NET_SERVICE_REQUEST_ICMP_RECV,
    NET_SERVICE_REQUEST_ICMP_SEND, NET_SERVICE_REQUEST_RECV, NET_SERVICE_REQUEST_SEND,
    NET_SERVICE_REQUEST_STATS, NET_SERVICE_REQUEST_TCP_ACCEPT, NET_SERVICE_REQUEST_TCP_CONNECT,
    NET_SERVICE_REQUEST_TCP_RECV, NET_SERVICE_REQUEST_TCP_SEND, NET_SERVICE_REQUEST_UDP_RECV,
    NET_SERVICE_REQUEST_UDP_SEND,
};

pub fn net_service_send(
    service_port: CapabilityDescriptor,
    buffer_addr: Word,
    buffer_len: Word,
) -> Result<Word, RequestError> {
    let (status, detail0, _) = call_port(
        service_port,
        NET_SERVICE_REQUEST_SEND,
        buffer_addr,
        buffer_len,
        0,
        0,
        3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(detail0)
}

pub fn net_service_recv(
    service_port: CapabilityDescriptor,
    buffer_addr: Word,
    buffer_len: Word,
) -> Result<Word, RequestError> {
    let (status, detail0, _) = call_port(
        service_port,
        NET_SERVICE_REQUEST_RECV,
        buffer_addr,
        buffer_len,
        0,
        0,
        3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(detail0)
}

pub fn net_service_control(
    service_port: CapabilityDescriptor,
    control_code: Word,
    arg0: Word,
    arg1: Word,
) -> Result<(), RequestError> {
    let (status, _, _) = net_service_control_ex(service_port, control_code, arg0, arg1)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}

pub fn net_service_control_ex(
    service_port: CapabilityDescriptor,
    control_code: Word,
    arg0: Word,
    arg1: Word,
) -> Result<(Word, Word, Word), RequestError> {
    let (status, detail0, detail1) = call_port(
        service_port,
        NET_SERVICE_REQUEST_CONTROL,
        control_code,
        arg0,
        arg1,
        0,
        4,
    )?;
    Ok((status, detail0, detail1))
}

pub fn net_service_attach_rx_notification(
    service_port: CapabilityDescriptor,
    source_notification_slot: Word,
) -> Result<(), RequestError> {
    net_service_control(
        service_port,
        super::constants::NET_SERVICE_CONTROL_ATTACH_RX_NOTIFICATION,
        source_notification_slot,
        0,
    )
}

pub fn net_service_stats(service_port: CapabilityDescriptor) -> Result<(Word, Word), RequestError> {
    let (status, detail0, detail1) =
        call_port(service_port, NET_SERVICE_REQUEST_STATS, 0, 0, 0, 0, 1)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((detail0, detail1))
}

pub fn net_service_readiness(
    service_port: CapabilityDescriptor,
    kind: Word,
    id: Word,
) -> Result<Word, RequestError> {
    let (status, ready, _) = call_port(
        service_port,
        super::NET_SERVICE_REQUEST_READINESS,
        kind,
        id,
        0,
        0,
        3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(ready)
}

pub fn net_service_ipv4_config(
    service_port: CapabilityDescriptor,
) -> Result<([u8; 4], [u8; 4], [u8; 4]), RequestError> {
    let (status, ip_gateway, dns) = net_service_control_ex(
        service_port,
        super::constants::NET_SERVICE_CONTROL_GET_IPV4_CONFIG,
        0,
        0,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((
        unpack_ipv4((ip_gateway >> 32) as u32),
        unpack_ipv4((ip_gateway & 0xffff_ffff) as u32),
        unpack_ipv4(dns as u32),
    ))
}

pub fn net_service_ipv4_netmask(
    service_port: CapabilityDescriptor,
) -> Result<[u8; 4], RequestError> {
    let (status, mask, _) = net_service_control_ex(
        service_port,
        super::constants::NET_SERVICE_CONTROL_GET_IPV4_NETMASK,
        0,
        0,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(unpack_ipv4(mask as u32))
}

pub fn net_service_arp_snapshot(
    service_port: CapabilityDescriptor,
    offset: Word,
    capacity: Word,
) -> Result<Word, RequestError> {
    let (status, count, _) = call_port(
        service_port,
        super::NET_SERVICE_REQUEST_ARP_SNAPSHOT,
        offset,
        capacity,
        0,
        0,
        3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(count)
}

pub fn net_service_mac_address(
    service_port: CapabilityDescriptor,
) -> Result<[u8; 6], RequestError> {
    net_service_link(service_port).map(|(address, _)| address)
}

/// Snapshot the MAC and virtual link state in the same service call.
pub fn net_service_link(
    service_port: CapabilityDescriptor,
) -> Result<([u8; 6], bool), RequestError> {
    let (status, mac, flags) = net_service_control_ex(
        service_port,
        super::constants::NET_SERVICE_CONTROL_GET_MAC,
        0,
        0,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    let address = [
        ((mac >> 40) & 0xff) as u8,
        ((mac >> 32) & 0xff) as u8,
        ((mac >> 24) & 0xff) as u8,
        ((mac >> 16) & 0xff) as u8,
        ((mac >> 8) & 0xff) as u8,
        (mac & 0xff) as u8,
    ];
    Ok((address, flags & super::constants::NET_SERVICE_MAC_LINK_DOWN == 0))
}

fn unpack_ipv4(value: u32) -> [u8; 4] {
    [
        ((value >> 24) & 0xff) as u8,
        ((value >> 16) & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        (value & 0xff) as u8,
    ]
}

pub fn net_service_udp_send(
    service_port: CapabilityDescriptor,
    payload_offset: Word,
    payload_len: Word,
    src_port: u16,
    dst_port: u16,
    dst_ip_be: u32,
) -> Result<Word, RequestError> {
    let ports = ((src_port as Word) << 16) | (dst_port as Word);
    let (status, sent, _) = call_port(
        service_port,
        NET_SERVICE_REQUEST_UDP_SEND,
        payload_offset,
        payload_len,
        ports,
        dst_ip_be as Word,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(sent)
}

pub fn net_service_udp_recv(
    service_port: CapabilityDescriptor,
    meta_offset: Word,
    payload_offset: Word,
    max_len: Word,
) -> Result<Word, RequestError> {
    net_service_udp_recv_on_port(service_port, 0, meta_offset, payload_offset, max_len)
}

pub fn net_service_udp_recv_on_port(
    service_port: CapabilityDescriptor,
    local_port: u16,
    meta_offset: Word,
    payload_offset: Word,
    max_len: Word,
) -> Result<Word, RequestError> {
    let (status, received, _) = call_port(
        service_port,
        NET_SERVICE_REQUEST_UDP_RECV,
        meta_offset,
        payload_offset,
        max_len,
        local_port as Word,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(received)
}

pub fn net_service_tcp_send(
    service_port: CapabilityDescriptor,
    payload_offset: Word,
    payload_len: Word,
    flags: Word,
) -> Result<Word, RequestError> {
    net_service_tcp_send_on_connection(service_port, 0, payload_offset, payload_len, flags)
}

pub fn net_service_tcp_send_on_connection(
    service_port: CapabilityDescriptor,
    connection_id: Word,
    payload_offset: Word,
    payload_len: Word,
    flags: Word,
) -> Result<Word, RequestError> {
    let (status, sent, _) = call_port(
        service_port,
        NET_SERVICE_REQUEST_TCP_SEND,
        payload_offset,
        payload_len,
        flags,
        connection_id,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(sent)
}

pub fn net_service_tcp_recv(
    service_port: CapabilityDescriptor,
    meta_offset: Word,
    payload_offset: Word,
    max_len: Word,
) -> Result<Word, RequestError> {
    let (received, _) =
        net_service_tcp_recv_ex(service_port, meta_offset, payload_offset, max_len)?;
    Ok(received)
}

pub fn net_service_tcp_recv_ex(
    service_port: CapabilityDescriptor,
    meta_offset: Word,
    payload_offset: Word,
    max_len: Word,
) -> Result<(Word, Word), RequestError> {
    net_service_tcp_recv_on_connection(service_port, 0, meta_offset, payload_offset, max_len)
}

pub fn net_service_tcp_recv_on_connection(
    service_port: CapabilityDescriptor,
    connection_id: Word,
    meta_offset: Word,
    payload_offset: Word,
    max_len: Word,
) -> Result<(Word, Word), RequestError> {
    let (status, received, connection_id) = call_port(
        service_port,
        NET_SERVICE_REQUEST_TCP_RECV,
        meta_offset,
        payload_offset,
        max_len,
        connection_id,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((received, connection_id))
}

pub fn net_service_tcp_accept(
    service_port: CapabilityDescriptor,
    local_port: u16,
    meta_offset: Word,
) -> Result<Word, RequestError> {
    let (status, connection_id, _) = call_port(
        service_port,
        NET_SERVICE_REQUEST_TCP_ACCEPT,
        meta_offset,
        local_port as Word,
        0,
        0,
        2,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(connection_id)
}

pub struct TcpExchange {
    pub sent: Word,
    pub send_status: Word,
    pub received: Word,
    pub connection_id: Word,
    pub local_fin: bool,
}

pub fn net_service_tcp_batch(
    port: CapabilityDescriptor,
    tx_offset: Word,
    tx_count: Word,
    rx_offset: Word,
    rx_slots: Word,
) -> Result<Word, RequestError> {
    let (status, completed, received) = call_port(
        port,
        super::NET_SERVICE_REQUEST_TCP_BATCH,
        tx_offset,
        tx_count,
        rx_offset,
        rx_slots,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if completed != tx_count || received > rx_slots {
        return Err(RequestError::Protocol);
    }
    Ok(received)
}
impl TcpExchange {
    pub fn send_result(&self) -> Result<Word, RequestError> {
        if self.send_status != OS_RESPONSE_OK {
            return Err(RequestError::Status(self.send_status));
        }
        Ok(self.sent)
    }
}
pub fn net_service_tcp_exchange(
    port: CapabilityDescriptor,
    connection_id: Word,
    offset: Word,
    len: Word,
    flags: Word,
    receive: bool,
) -> Result<TcpExchange, RequestError> {
    let flags = flags
        | if receive {
            super::NET_TCP_EXCHANGE_RECEIVE
        } else {
            0
        };
    let (status, tx, rx) = call_port(
        port,
        super::NET_SERVICE_REQUEST_TCP_EXCHANGE,
        offset,
        len,
        flags,
        connection_id,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    let result = TcpExchange {
        sent: tx >> 32,
        send_status: tx & 0xffff_ffff,
        received: rx & 0xffff,
        connection_id: (rx >> 16) & 0xffff_ffff,
        local_fin: rx & super::NET_TCP_EXCHANGE_LOCAL_FIN != 0,
    };
    if result.sent > len
        || result.received > super::NET_TCP_EXCHANGE_RX_MAX
        || (!receive && rx != 0)
        || (result.connection_id == 0 && result.received != 0)
        || rx >> 49 != 0
        || (result.local_fin && (result.received != 0 || result.connection_id == 0))
    {
        return Err(RequestError::Protocol);
    }
    Ok(result)
}

pub fn net_service_tcp_connect(
    service_port: CapabilityDescriptor,
    local_port: u16,
    peer_ip_be: u32,
    peer_port: u16,
) -> Result<Word, RequestError> {
    let ports = ((local_port as Word) << 16) | peer_port as Word;
    let (status, connection_id, _) = call_port(
        service_port,
        NET_SERVICE_REQUEST_TCP_CONNECT,
        peer_ip_be as Word,
        ports,
        0,
        0,
        3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(connection_id)
}

pub fn net_service_dns_query(
    service_port: CapabilityDescriptor,
    name_offset: Word,
    name_len: Word,
    out_ip_offset: Word,
    timeout_ms: Word,
) -> Result<Word, RequestError> {
    let (status, ip_be, _) = call_port(
        service_port,
        NET_SERVICE_REQUEST_DNS_QUERY,
        name_offset,
        name_len,
        out_ip_offset,
        timeout_ms,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(ip_be)
}

pub fn net_service_icmp_send(
    service_port: CapabilityDescriptor,
    payload_offset: Word,
    payload_len: Word,
    identifier: u16,
    dst_ip_be: u32,
) -> Result<Word, RequestError> {
    let (status, sent, _) = call_port(
        service_port,
        NET_SERVICE_REQUEST_ICMP_SEND,
        payload_offset,
        payload_len,
        identifier as Word,
        dst_ip_be as Word,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(sent)
}

pub fn net_service_icmp_recv(
    service_port: CapabilityDescriptor,
    meta_offset: Word,
    payload_offset: Word,
    max_len: Word,
    identifier: u16,
) -> Result<Word, RequestError> {
    let (status, received, _) = call_port(
        service_port,
        NET_SERVICE_REQUEST_ICMP_RECV,
        meta_offset,
        payload_offset,
        max_len,
        identifier as Word,
        5,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(received)
}
