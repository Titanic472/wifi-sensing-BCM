//! Latarka telefonu: serwer (port phone_torch.py) i sterowanie detektorem
//! (port frontend/tests/test_torch_sync.py).

mod common;

use std::sync::{Arc, Mutex};

use wifi_panel::torch::PhoneTorch;
use wifi_panel::torch_sync::{TorchControl, TorchSync, OFF_DELAY_S};
use wifi_sensing::model::State;
use wifi_sensing::null_log;

use common::{get, next_data, observation, open_stream};

/// Jak PhoneTorch, ale zapisuje kazde ustawienie.
#[derive(Default)]
struct FakeTorch {
    value: Mutex<bool>,
    changes: Mutex<Vec<bool>>,
}

impl TorchControl for FakeTorch {
    fn anybody_here(&self) -> bool {
        *self.value.lock().unwrap()
    }
    fn set_anybody_here(&self, value: bool) {
        *self.value.lock().unwrap() = value;
        self.changes.lock().unwrap().push(value);
    }
}

impl FakeTorch {
    fn changes(&self) -> Vec<bool> {
        self.changes.lock().unwrap().clone()
    }
}

fn make_sync(off_delay_s: f64) -> (Arc<FakeTorch>, TorchSync) {
    let torch = Arc::new(FakeTorch::default());
    let sync = TorchSync::new(torch.clone() as Arc<dyn TorchControl>, off_delay_s, null_log());
    (torch, sync)
}

const EMPTY: Option<State> = Some(State::Empty);
const MOTION: Option<State> = Some(State::Motion);
const STATIC: Option<State> = Some(State::Static);

#[test]
fn presence_turns_torch_on_immediately() {
    for state in [MOTION, STATIC] {
        let (torch, mut sync) = make_sync(OFF_DELAY_S);
        sync.update(EMPTY, 0.0);
        assert!(torch.changes().is_empty());
        assert!(sync.update(state, 1.0));
        assert_eq!(torch.changes(), vec![true]);
    }
}

#[test]
fn torch_goes_off_ten_seconds_after_last_presence() {
    let (torch, mut sync) = make_sync(OFF_DELAY_S);
    sync.update(MOTION, 100.0);
    sync.update(STATIC, 102.0); // dalej obecnosc: licznik od 102 s
    sync.update(EMPTY, 103.0);
    sync.update(EMPTY, 111.9);
    assert_eq!(torch.changes(), vec![true]);
    sync.update(EMPTY, 112.0);
    assert_eq!(torch.changes(), vec![true, false]);
    sync.update(EMPTY, 130.0);
    assert_eq!(torch.changes(), vec![true, false]); // bez powtorzen
}

#[test]
fn presence_during_countdown_restarts_it() {
    let (torch, mut sync) = make_sync(OFF_DELAY_S);
    sync.update(MOTION, 0.0);
    sync.update(EMPTY, 1.0);
    sync.update(STATIC, 8.0); // ktos wrocil przed uplywem 10 s
    sync.update(EMPTY, 9.0);
    sync.update(EMPTY, 17.9);
    assert_eq!(torch.changes(), vec![true]);
    sync.update(EMPTY, 18.0);
    assert_eq!(torch.changes(), vec![true, false]);
}

#[test]
fn no_presence_keeps_torch_off() {
    for state in [None, EMPTY, Some(State::NoCalibration), Some(State::Calibrating)] {
        let (torch, mut sync) = make_sync(OFF_DELAY_S);
        for t in 0..30 {
            sync.update(state, t as f64);
        }
        assert!(torch.changes().is_empty());
    }
}

#[test]
fn off_delay_is_configurable() {
    let (torch, mut sync) = make_sync(2.0);
    sync.update(MOTION, 0.0);
    sync.update(EMPTY, 2.0);
    assert_eq!(torch.changes(), vec![true, false]);
}

#[test]
fn observe_reads_presence_detector_and_frame_time() {
    let (torch, mut sync) = make_sync(OFF_DELAY_S);
    sync.observe(&observation(5.0, 0.0, 0.0, State::Motion, true, 4));
    assert_eq!(torch.changes(), vec![true]);
    sync.observe(&observation(15.0, 0.0, 0.0, State::Empty, true, 4));
    assert_eq!(torch.changes(), vec![true, false]);
    let mut no_detector = observation(16.0, 0.0, 0.0, State::Motion, true, 4);
    no_detector.detectors.clear(); // brak detektora = brak obecnosci
    sync.observe(&no_detector);
    assert_eq!(torch.changes(), vec![true, false]);
}

#[test]
fn real_phone_torch_pushes_state_to_connected_phone() {
    let torch = PhoneTorch::new(null_log()); // bez serwera: tylko kolejki klientow
    let (_, mut rx) = torch.subscribe();
    assert_eq!(rx.try_recv().ok(), Some(false)); // stan poczatkowy po podlaczeniu
    let mut sync = TorchSync::new(Arc::new(torch.clone()) as Arc<dyn TorchControl>, OFF_DELAY_S, null_log());
    sync.update(MOTION, 0.0);
    sync.update(EMPTY, 10.0);
    assert_eq!([rx.try_recv().ok(), rx.try_recv().ok()], [Some(true), Some(false)]);
    assert!(rx.try_recv().is_err());
    torch.set_anybody_here(false); // bez zmiany: nic nie wysyla
    assert!(rx.try_recv().is_err());
    torch.toggle();
    assert_eq!(rx.try_recv().ok(), Some(true));
    assert!(torch.anybody_here());
}

#[test]
fn torch_server_serves_page_state_and_events() {
    let torch = PhoneTorch::start("127.0.0.1", 0, null_log()).unwrap();
    let addr = torch.local_addr().unwrap();

    let res = get(addr, "/");
    assert_eq!(res.status, 200);
    assert_eq!(res.header("content-type"), Some("text/html; charset=utf-8"));
    assert!(res.text().contains("Phone Torch"));
    assert_eq!(get(addr, "/state").text(), r#"{"anybody_here": false}"#);
    assert_eq!(get(addr, "/nope").status, 404);

    let (head, mut reader) = open_stream(addr, "/events");
    assert!(head.to_ascii_lowercase().contains("content-type: text/event-stream"));
    assert_eq!(next_data(&mut reader), "off");
    assert_eq!(torch.client_count(), 1);
    torch.set_anybody_here(true);
    assert_eq!(next_data(&mut reader), "on");
    assert_eq!(get(addr, "/state").text(), r#"{"anybody_here": true}"#);
    torch.set_anybody_here(false);
    assert_eq!(next_data(&mut reader), "off");
    torch.stop();
    assert!(torch.local_addr().is_none());
}

#[test]
fn torch_port_in_use_is_an_error() {
    let torch = PhoneTorch::start("127.0.0.1", 0, null_log()).unwrap();
    let port = torch.local_addr().unwrap().port();
    assert!(PhoneTorch::start("127.0.0.1", port, null_log()).is_err());
    torch.stop();
}
