//! 按前台策略分发 Modbus 轮询。
//!
//! | [`super::poll_policy::PollForeground`] | 行为 |
//! |----------------------------------------|------|
//! | `Dashboard` | [`super::poll::poll_dashboard`]（TLV 时属性与功率同一次） |
//! | `ModbusQuery` / `DeviceConfig` | 按项读保持寄存器，写入 `QueryPollSnapshot` |
//! | `ExternalDevices` | 写 21000=1，收组网配件列表，并读电池包汇总/详情 |
//! | `FaultAlarm` | 读当前故障/告警，并按页读历史日志 |
//! | `None` 或 OTA 忙 | 不发 Modbus |

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use log::{debug, info, warn};

use crate::services::modbus::{
    ModbusReadMode, QueryItemPollResult, QueryPollStatus, QueryPollTarget, SharedModbusLive,
    SharedQueryPollLive,
};

use super::modbus::{
    MODBUS_TLV_MAX_ITEMS_PER_BATCH, build_read_holding, coalesce_contiguous_tl_reads,
    format_query_value, tlv_block_register_values,
};
use super::poll::{
    ModbusGate, modbus_read, modbus_tlv_read, poll_dashboard, poll_external_devices,
    poll_fault_alarm, probe_modbus_capabilities, read_device_info_once,
};
use super::poll_policy::{
    PollForeground, QueryPollItemSpec, SharedPollPolicy, describe_poll_foreground,
    effective_foreground, ensure_dashboard_poll_if_idle,
};
use super::protocol::ProtocolSession;

/// 将单项轮询结果合并进共享快照；若该项相对上次有变化则返回 true。
fn publish_query_item(
    query_live: &SharedQueryPollLive,
    query_generation: &Arc<AtomicU64>,
    target: &QueryPollTarget,
    result: &QueryItemPollResult,
) {
    let Ok(mut live) = query_live.lock() else {
        warn!(target: "ble_gui::query_ui", "query_live 写入失败: lock poisoned");
        return;
    };

    let changed = if live.target != *target {
        live.target = target.clone();
        live.items.clear();
        live.items.push(result.clone());
        true
    } else if let Some(existing) = live
        .items
        .iter_mut()
        .find(|i| i.item_index == result.item_index)
    {
        if existing == result {
            false
        } else {
            *existing = result.clone();
            true
        }
    } else {
        live.items.push(result.clone());
        true
    };

    if changed {
        debug!(
            target: "ble_gui::query_ui",
            "query_live 单项更新 {:?} [#{}] result={} status={:?}",
            target,
            result.item_index,
            result.result,
            result.status,
        );
        query_generation.fetch_add(1, Ordering::Release);
    }
}

fn format_poll_item(values: &[u16], item: &QueryPollItemSpec) -> Result<String, String> {
    if let Some(bit) = item.bit {
        let word = values.first().copied().unwrap_or(0);
        Ok((((word >> bit) & 1) as u16).to_string())
    } else {
        format_query_value(values, item.value_type, item.scale)
    }
}

/// 根据当前前台策略执行一轮轮询；`None` 时不发任何 Modbus 请求。
pub async fn poll_foreground(
    policy: &SharedPollPolicy,
    protocol: &Arc<Mutex<ProtocolSession>>,
    write_tx: &tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    modbus_live: &SharedModbusLive,
    query_live: &SharedQueryPollLive,
    query_generation: &Arc<AtomicU64>,
    gate: &ModbusGate,
) -> bool {
    if write_tx.is_closed() {
        return false;
    }
    if !modbus_live
        .lock()
        .map(|l| l.capabilities_probed)
        .unwrap_or(false)
    {
        return false;
    }
    ensure_dashboard_poll_if_idle(policy);
    let foreground = effective_foreground(policy);
    match &foreground {
        PollForeground::None => false,
        PollForeground::Dashboard => poll_dashboard(protocol, write_tx, modbus_live, gate).await,
        PollForeground::ModbusQuery {
            tab_index,
            slave_id,
            items,
        } => {
            info!(
                target: "ble_gui::poll",
                "开始 {}",
                describe_poll_foreground(&foreground),
            );
            let target = QueryPollTarget::ModbusQuery {
                tab_index: *tab_index,
            };
            poll_register_items(
                protocol,
                write_tx,
                modbus_live,
                query_live,
                query_generation,
                gate,
                target,
                *slave_id,
                items,
            )
            .await
        }
        PollForeground::DeviceConfig {
            group_index,
            builtin,
            slave_id,
            items,
        } => {
            info!(
                target: "ble_gui::poll",
                "开始 {}",
                describe_poll_foreground(&foreground),
            );
            let target = QueryPollTarget::DeviceConfig {
                group_index: *group_index,
                builtin: *builtin,
            };
            poll_register_items(
                protocol,
                write_tx,
                modbus_live,
                query_live,
                query_generation,
                gate,
                target,
                *slave_id,
                items,
            )
            .await
        }
        PollForeground::ExternalDevices => {
            info!(
                target: "ble_gui::poll",
                "开始 {}",
                describe_poll_foreground(&foreground),
            );
            poll_external_devices(protocol, write_tx, modbus_live, gate).await
        }
        PollForeground::FaultAlarm => {
            info!(
                target: "ble_gui::poll",
                "开始 {}",
                describe_poll_foreground(&foreground),
            );
            poll_fault_alarm(protocol, write_tx, modbus_live, gate).await
        }
    }
}

/// 读一组寄存器项（查询页 / 设备配置共用）。
pub async fn poll_register_items(
    protocol: &Arc<Mutex<ProtocolSession>>,
    write_tx: &tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    modbus_live: &SharedModbusLive,
    query_live: &SharedQueryPollLive,
    query_generation: &Arc<AtomicU64>,
    gate: &ModbusGate,
    target: QueryPollTarget,
    slave_id: u8,
    items: &[QueryPollItemSpec],
) -> bool {
    let _guard = gate.lock().await;
    let use_tlv = modbus_live
        .lock()
        .map(|l| l.read_mode == ModbusReadMode::Tlv)
        .unwrap_or(false);

    if items.is_empty() {
        info!(
            target: "ble_gui::poll",
            "寄存器轮询完成 {:?} 从站={slave_id}（无项）",
            target,
        );
        return false;
    }

    if use_tlv {
        return poll_register_items_tlv(
            protocol,
            write_tx,
            query_live,
            query_generation,
            target,
            slave_id,
            items,
        )
        .await;
    }

    let mut any_ok = false;

    for item in items {
        let poll_result = match item.protocol_address {
            None => QueryItemPollResult {
                item_index: item.item_index,
                status: QueryPollStatus::BadAddress,
                result: item.register_text.clone(),
                ok: false,
            },
            Some(address) => {
                let count = item.register_count.max(1);
                match modbus_read(
                    protocol,
                    write_tx,
                    build_read_holding(slave_id, address, count),
                    slave_id,
                    count,
                )
                .await
                {
                    Ok(values) => match format_poll_item(&values, item) {
                        Ok(result) => {
                            any_ok = true;
                            info!(
                                target: "ble_gui::poll",
                                "轮询 {:?} 从站={slave_id} [#{}] {} → {result}",
                                target,
                                item.item_index,
                                item.register_text,
                            );
                            QueryItemPollResult {
                                item_index: item.item_index,
                                status: QueryPollStatus::Ok,
                                result,
                                ok: true,
                            }
                        }
                        Err(err) => QueryItemPollResult {
                            item_index: item.item_index,
                            status: QueryPollStatus::ParseError,
                            result: err,
                            ok: false,
                        },
                    },
                    Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => {
                        return false;
                    }
                    Err(err) => QueryItemPollResult {
                        item_index: item.item_index,
                        status: QueryPollStatus::Failed,
                        result: err.to_string(),
                        ok: false,
                    },
                }
            }
        };
        if poll_result.ok {
            any_ok = true;
        }
        publish_query_item(query_live, query_generation, &target, &poll_result);
    }

    info!(
        target: "ble_gui::poll",
        "寄存器轮询完成 {:?} 从站={slave_id} 共 {} 项",
        target,
        items.len(),
    );

    any_ok || !items.is_empty()
}

async fn poll_register_items_tlv(
    protocol: &Arc<Mutex<ProtocolSession>>,
    write_tx: &tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    query_live: &SharedQueryPollLive,
    query_generation: &Arc<AtomicU64>,
    target: QueryPollTarget,
    slave_id: u8,
    items: &[QueryPollItemSpec],
) -> bool {
    let mut spans = Vec::new();
    let mut valid_items = Vec::new();

    for item in items {
        match item.protocol_address {
            None => {
                let poll_result = QueryItemPollResult {
                    item_index: item.item_index,
                    status: QueryPollStatus::BadAddress,
                    result: item.register_text.clone(),
                    ok: false,
                };
                publish_query_item(query_live, query_generation, &target, &poll_result);
            }
            Some(address) => {
                let count = item.register_count.max(1);
                spans.push((slave_id, address, count));
                valid_items.push(item);
            }
        }
    }

    if spans.is_empty() {
        return false;
    }

    // 同一从站上首尾相接的寄存器并成一条再发出去，回来按原卡片地址切开。
    let blocks = coalesce_contiguous_tl_reads(&spans);
    let mut any_ok = false;
    for batch in blocks.chunks(MODBUS_TLV_MAX_ITEMS_PER_BATCH) {
        let specs: Vec<_> = batch.iter().map(|block| block.spec).collect();
        let results = match modbus_tlv_read(protocol, write_tx, &specs).await {
            Ok(results) => results,
            Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => return false,
            Err(err) => {
                let err_text = err.to_string();
                for block in batch {
                    for member in &block.members {
                        let item = valid_items[member.source_index];
                        publish_query_item(
                            query_live,
                            query_generation,
                            &target,
                            &QueryItemPollResult {
                                item_index: item.item_index,
                                status: QueryPollStatus::Failed,
                                result: err_text.clone(),
                                ok: false,
                            },
                        );
                    }
                }
                continue;
            }
        };

        for block in batch {
            for member in &block.members {
                let item = valid_items[member.source_index];
                let poll_result = match tlv_block_register_values(
                    &results,
                    block.spec.slave_addr,
                    block.spec.reg_addr,
                    member.register_offset,
                    member.register_count,
                ) {
                    Ok(values) => match format_poll_item(&values, item) {
                        Ok(result) => {
                            any_ok = true;
                            QueryItemPollResult {
                                item_index: item.item_index,
                                status: QueryPollStatus::Ok,
                                result,
                                ok: true,
                            }
                        }
                        Err(err) => QueryItemPollResult {
                            item_index: item.item_index,
                            status: QueryPollStatus::ParseError,
                            result: err,
                            ok: false,
                        },
                    },
                    Err(err) => QueryItemPollResult {
                        item_index: item.item_index,
                        status: QueryPollStatus::Failed,
                        result: err.to_string(),
                        ok: false,
                    },
                };
                if poll_result.ok {
                    any_ok = true;
                }
                publish_query_item(query_live, query_generation, &target, &poll_result);
            }
        }
    }

    any_ok || !items.is_empty()
}

/// Modbus 链路就绪后：先 POST-KEX 探测（读 1～16，看寄存器 3 bit3）。
/// 主页且设备支持 TLV 时，功率、状态和属性同一次组合读；没拿齐再补读。
/// 其它页面仍先读设备信息，再拉当前页。收到回复后立刻发下一笔，中间不加周期间隔。
pub async fn poll_foreground_once(
    policy: &SharedPollPolicy,
    protocol: &Arc<Mutex<ProtocolSession>>,
    write_tx: &tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    modbus_live: &SharedModbusLive,
    query_live: &SharedQueryPollLive,
    query_generation: &Arc<AtomicU64>,
    gate: &ModbusGate,
) {
    if policy.lock().map(|p| p.modbus_disabled).unwrap_or(false) {
        return;
    }
    let ready = protocol.lock().expect("protocol lock").modbus_ready();
    if !ready {
        return;
    }
    if policy.lock().map(|p| p.ota_busy).unwrap_or(false) {
        return;
    }
    {
        let _guard = gate.lock().await;
        if !probe_modbus_capabilities(protocol, write_tx, modbus_live).await {
            super::link_log::link_mark("能力探测中断（链路断开），本轮不查询");
            return;
        }
    }
    ensure_dashboard_poll_if_idle(policy);
    let page_in_one_read = {
        let tlv = modbus_live
            .lock()
            .map(|live| live.read_mode == ModbusReadMode::Tlv)
            .unwrap_or(false);
        tlv && matches!(effective_foreground(policy), PollForeground::Dashboard)
    };
    if page_in_one_read {
        let query_started = std::time::Instant::now();
        let ok = poll_foreground(
            policy,
            protocol,
            write_tx,
            modbus_live,
            query_live,
            query_generation,
            gate,
        )
        .await;
        let loaded = modbus_live
            .lock()
            .is_ok_and(|live| live.device_info_loaded && live.identity_loaded);
        if !loaded {
            super::link_log::link_mark("属性或版本没在组合读里拿齐，开始分段补读");
            let fill_started = std::time::Instant::now();
            let _guard = gate.lock().await;
            read_device_info_once(protocol, write_tx, modbus_live).await;
            super::link_log::link_mark(&format!(
                "分段补读结束 耗时{}ms",
                fill_started.elapsed().as_millis()
            ));
        }
        if ok {
            super::link_log::link_done(&format!(
                "TLV 查询已确认 本段耗时{}ms",
                query_started.elapsed().as_millis()
            ));
        } else {
            super::link_log::link_mark(&format!(
                "TLV 查询未确认 本段耗时{}ms，下一轮再试",
                query_started.elapsed().as_millis()
            ));
        }
        return;
    }
    {
        let _guard = gate.lock().await;
        read_device_info_once(protocol, write_tx, modbus_live).await;
    }
    let query_started = std::time::Instant::now();
    let ok = poll_foreground(
        policy,
        protocol,
        write_tx,
        modbus_live,
        query_live,
        query_generation,
        gate,
    )
    .await;
    if ok {
        super::link_log::link_done(&format!(
            "常规查询已完成 本段耗时{}ms",
            query_started.elapsed().as_millis()
        ));
    } else {
        super::link_log::link_mark(&format!(
            "常规查询未完成 本段耗时{}ms",
            query_started.elapsed().as_millis()
        ));
    }
}
