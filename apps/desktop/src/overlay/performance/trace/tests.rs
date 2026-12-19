use super::*;

#[test]
fn only_successful_present_pairs_for_the_selected_process_are_counted() {
    let (tx, rx) = mpsc::sync_channel(2);
    let mut consumer = Consumer {
        pid: 7,
        tx,
        pending: HashMap::new(),
        overflow: Arc::new(AtomicBool::new(false)),
    };
    let header = |provider, id, thread| EVENT_HEADER {
        ProviderId: provider,
        ProcessId: 7,
        ThreadId: thread,
        TimeStamp: 50,
        EventDescriptor: EVENT_DESCRIPTOR {
            Id: id,
            ..Default::default()
        },
        ..Default::default()
    };
    let chain = 0x1234_5678_0000_00abu64;
    let mut payload = [0; 24];
    payload[..8].copy_from_slice(&chain.to_le_bytes());
    let start = header(DXGI, 42, 1);
    let stop = header(DXGI, 43, 1);
    consumer.record(
        &EVENT_HEADER {
            ProcessId: 8,
            ..start
        },
        &payload,
    );
    consumer.record(&stop, &[0; 4]);
    consumer.record(&start, &payload[..7]);
    consumer.record(&stop, &[0; 4]);
    payload[8] = 1; // DXGI_PRESENT_TEST
    consumer.record(&start, &payload);
    consumer.record(&stop, &[0; 4]);
    payload[8] = 0;
    consumer.record(&start, &payload);
    consumer.record(&stop, &1u32.to_le_bytes());
    consumer.record(&start, &payload);
    consumer.record(&header(DXGI, 43, 2), &[0; 4]);
    assert!(rx.try_recv().is_err());
    consumer.record(
        &EVENT_HEADER {
            TimeStamp: 80,
            ..stop
        },
        &[0; 4],
    );
    let event = rx.try_recv().unwrap();
    assert_eq!((event.key, event.qpc), ((10, chain), 50));
    consumer.record(&header(DXGI, 55, 1), &payload);
    consumer.record(&header(DXGI, 56, 1), &[0; 4]);
    assert_eq!(rx.try_recv().unwrap().key, (10, chain));

    let d3d = EVENT_HEADER {
        Flags: EVENT_HEADER_FLAG_32_BIT_HEADER as u16,
        ..header(D3D9, 1, 1)
    };
    for _ in 0..3 {
        consumer.record(&d3d, &[17, 0, 0, 0, 1, 0, 0, 0]);
        consumer.record(&header(D3D9, 2, 1), &[0; 4]);
    }
    assert!(consumer.overflow.load(Ordering::Relaxed));
    assert_eq!(rx.try_recv().unwrap().key, (9, 17));
}

#[test]
fn permissions_are_distinguished_from_unsupported_collection() {
    assert_eq!(check(ERROR_ACCESS_DENIED), Err(Frames::Denied));
    assert_eq!(check(ERROR_PRIVILEGE_NOT_HELD), Err(Frames::Denied));
    assert!(matches!(Trace::start(0), Err(Frames::Unavailable)));
}
