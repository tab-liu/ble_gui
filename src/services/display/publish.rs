//! 旧的本机 Windows 广播。Display 页已改走 DispHost，这个文件不再编进程序。
//!
//! 本机 BLE 广播。Windows 用 `BluetoothLEAdvertisementPublisher` 发厂商数据。

#[cfg(windows)]
mod imp {
    use std::future::IntoFuture;
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use windows::Devices::Bluetooth::Advertisement::{
        BluetoothLEAdvertisementPublisher, BluetoothLEAdvertisementPublisherStatus,
        BluetoothLEManufacturerData,
    };
    use windows::Devices::Bluetooth::BluetoothAdapter;
    use windows::Storage::Streams::DataWriter;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
    };

    use super::super::frame::{mac_from_bluetooth_address, COMPANY_ID};

    enum Req {
        Publish {
            data: Vec<u8>,
            done: tokio::sync::oneshot::Sender<Result<(), String>>,
        },
        Stop,
    }

    /// 广播必须放在带消息循环的线程上。后台异步线程里 `Start` 会停在等待，天线没有包。
    pub struct Advertiser {
        tx: Option<Sender<Req>>,
        thread: Option<JoinHandle<()>>,
    }

    impl Advertiser {
        pub fn new() -> Result<Self, String> {
            let (tx, rx) = mpsc::channel();
            let thread = thread::Builder::new()
                .name("ble-adv".into())
                .spawn(move || publisher_thread(rx))
                .map_err(|err| format!("创建蓝牙广播线程失败：{err}"))?;
            Ok(Self {
                tx: Some(tx),
                thread: Some(thread),
            })
        }

        pub async fn publish(&mut self, data: &[u8]) -> Result<(), String> {
            let Some(tx) = self.tx.as_ref() else {
                return Err("广播线程已退出".into());
            };
            let (done_tx, done_rx) = tokio::sync::oneshot::channel();
            tx.send(Req::Publish {
                data: data.to_vec(),
                done: done_tx,
            })
            .map_err(|_| "广播线程已退出".to_string())?;
            done_rx
                .await
                .map_err(|_| "广播线程没有回应".to_string())?
        }

        pub fn stop(&mut self) {
            if let Some(tx) = self.tx.as_ref() {
                let _ = tx.send(Req::Stop);
            }
        }
    }

    impl Drop for Advertiser {
        fn drop(&mut self) {
            self.tx.take();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn publisher_thread(rx: Receiver<Req>) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let publisher = match BluetoothLEAdvertisementPublisher::new() {
            Ok(publisher) => {
                let _ = publisher.SetUseExtendedAdvertisement(false);
                let _ = publisher.SetIncludeTransmitPowerLevel(false);
                let _ = publisher.SetIsAnonymous(false);
                publisher
            }
            Err(err) => {
                let msg = format!("创建蓝牙广播失败：{err}");
                while let Ok(req) = rx.recv() {
                    if let Req::Publish { done, .. } = req {
                        let _ = done.send(Err(msg.clone()));
                    }
                }
                return;
            }
        };
        let mut started = false;
        loop {
            pump();
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(Req::Publish { data, done }) => {
                    let result = start_publisher(&publisher, &data, &mut started);
                    let _ = done.send(result);
                }
                Ok(Req::Stop) => {
                    if started {
                        let _ = publisher.Stop();
                        started = false;
                        pump_for(Duration::from_millis(200));
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    if started {
                        let _ = publisher.Stop();
                    }
                    break;
                }
            }
        }
    }

    fn start_publisher(
        publisher: &BluetoothLEAdvertisementPublisher,
        data: &[u8],
        started: &mut bool,
    ) -> Result<(), String> {
        if *started {
            let _ = publisher.Stop();
            *started = false;
            pump_for(Duration::from_millis(200));
        }
        {
            let advertisement = publisher
                .Advertisement()
                .map_err(|err| format!("读取广播内容失败：{err}"))?;
            let list = advertisement
                .ManufacturerData()
                .map_err(|err| format!("读取厂商数据失败：{err}"))?;
            list.Clear()
                .map_err(|err| format!("清空厂商数据失败：{err}"))?;
            list.Append(&manufacturer_data(data)?)
                .map_err(|err| format!("写入厂商数据失败：{err}"))?;
        }
        publisher
            .Start()
            .map_err(|err| format!("启动蓝牙广播失败：{err}"))?;
        *started = true;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            pump();
            let status = publisher
                .Status()
                .map_err(|err| format!("读取广播状态失败：{err}"))?;
            if status == BluetoothLEAdvertisementPublisherStatus::Started {
                return Ok(());
            }
            if status == BluetoothLEAdvertisementPublisherStatus::Aborted {
                let _ = publisher.Stop();
                *started = false;
                return Err(
                    "系统中止了蓝牙广播。扫描和广播不能同时占用收音机；若扫描已停仍中止，这块适配器不能做外设广播"
                        .into(),
                );
            }
            thread::sleep(Duration::from_millis(20));
        }
        let status = publisher.Status().ok();
        let _ = publisher.Stop();
        *started = false;
        Err(format!(
            "蓝牙广播没有进入发送（{}）。扫描还开着的话 Windows 不会对外发包",
            status.map(status_name).unwrap_or("状态未知")
        ))
    }

    fn pump() {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn pump_for(total: Duration) {
        let deadline = Instant::now() + total;
        while Instant::now() < deadline {
            pump();
            thread::sleep(Duration::from_millis(20));
        }
    }

    pub async fn local_ble_mac() -> Result<[u8; 6], String> {
        let adapter = BluetoothAdapter::GetDefaultAsync()
            .map_err(|err| format!("读取蓝牙适配器失败：{err}"))?
            .into_future()
            .await
            .map_err(|err| format!("读取蓝牙适配器失败：{err}"))?;
        let addr = adapter
            .BluetoothAddress()
            .map_err(|err| format!("读取本机蓝牙地址失败：{err}"))?;
        mac_from_bluetooth_address(addr).ok_or_else(|| "本机蓝牙地址为空".into())
    }

    fn status_name(status: BluetoothLEAdvertisementPublisherStatus) -> &'static str {
        use BluetoothLEAdvertisementPublisherStatus as S;
        if status == S::Created {
            "未启动"
        } else if status == S::Waiting {
            "仍在等待收音机"
        } else if status == S::Started {
            "正在发送"
        } else if status == S::Stopping {
            "正在停止"
        } else if status == S::Stopped {
            "已停止"
        } else if status == S::Aborted {
            "已中止"
        } else {
            "未知"
        }
    }

    fn manufacturer_data(data: &[u8]) -> Result<BluetoothLEManufacturerData, String> {
        let writer = DataWriter::new().map_err(|err| format!("准备广播数据失败：{err}"))?;
        writer
            .WriteBytes(data)
            .map_err(|err| format!("准备广播数据失败：{err}"))?;
        let buffer = writer
            .DetachBuffer()
            .map_err(|err| format!("准备广播数据失败：{err}"))?;
        BluetoothLEManufacturerData::Create(COMPANY_ID, &buffer)
            .map_err(|err| format!("准备厂商数据失败：{err}"))
    }
}

#[cfg(not(windows))]
mod imp {
    pub struct Advertiser;

    impl Advertiser {
        pub fn new() -> Result<Self, String> {
            Err("当前系统不能发蓝牙广播".into())
        }

        pub async fn publish(&mut self, _data: &[u8]) -> Result<(), String> {
            Err("当前系统不能发蓝牙广播".into())
        }

        pub fn stop(&mut self) {}
    }

    pub async fn local_ble_mac() -> Result<[u8; 6], String> {
        Err("当前系统不能读取本机蓝牙地址".into())
    }
}

pub use imp::{local_ble_mac, Advertiser};
