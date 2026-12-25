//! The power fails at random moments of a module's life, again and again. What was reported as
//! saved is still there after each boot.
//!
//! The moments are random but the same in every run. A failure prints the number of its case.

use std::collections::{BTreeMap, BTreeSet};

use rstart_proto::{LogBody, Packet, TelemetrySnapshot, TripRecord};

use super::saves::finished_run;
use super::*;
use crate::testing::{trip, Relay};
use crate::TripStore;

const CASES: u64 = 3;
const BOOTS: u32 = 25;

/// Things with a number each, from when they are made until somebody else has them.
#[derive(Default)]
struct Numbered {
    /// Those reported as saved, or found in flash by a boot.
    saved: BTreeSet<u64>,
    handed_over: BTreeSet<u64>,
}

impl Numbered {
    fn check(&mut self, what: &str, found: impl Iterator<Item = u64>) {
        let found: BTreeSet<u64> = found.collect();
        for id in self.saved.difference(&self.handed_over) {
            assert!(found.contains(id), "{what} {id} is lost: {found:?}");
        }
        self.saved.extend(found);
    }
}

/// What the owner may count on, whatever happens to the power.
#[derive(Default)]
struct Owner {
    /// Every command, alert, record, trip and run gets the next number.
    last_id: u64,
    /// The highest counter reported as saved, and the highest used.
    counters: (u64, u64),
    trips: Numbered,
    runs: Numbered,
    alerts: Numbered,
    records: Numbered,
    relay: Relay,
    /// Which alert or record the relay got under which number.
    sent: [BTreeMap<u32, u64>; 2],
}

impl Owner {
    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    /// The relay takes a packet. It drops what has the number of something it already has.
    fn receive(&mut self, packet: &Packet) -> Packet {
        let mut note = |stream: usize, seq: u32, id: u64| {
            let first = *self.sent[stream].entry(seq).or_insert(id);
            assert_eq!(first, id, "number {seq} used twice");
        };
        match packet {
            Packet::AlertPush {
                alert_seq,
                alert: AlertEvent::OtaCompleted { firmware_version },
                ..
            } => note(0, *alert_seq, u64::from(*firmware_version)),
            Packet::LogPush(chunk) => chunk.records().for_each(|record| match record.body {
                LogBody::Fix(fix) => note(1, record.seq, fix.lat_e7 as u64),
                other => panic!("{other:?}"),
            }),
            other => panic!("{other:?}"),
        }
        self.relay.handle(packet).expect("an ack")
    }

    /// Everything that was saved has reached the relay by now.
    fn check_received(&mut self) {
        let [alerts, records] = &self.sent;
        let received = self.relay.alerts.iter().map(|seq| alerts[seq]);
        self.alerts.check("alert", received);
        let received = self.relay.records.iter().map(|(seq, _)| records[seq]);
        self.records.check("record", received);
    }
}

fn trip_ids(trips: &TripQueue) -> impl Iterator<Item = u64> + '_ {
    (0..trips.len()).filter_map(|i| Some(u64::from(trips.get(i)?.trip_id)))
}

/// The numbers of the finished runs in flash.
async fn stored_runs(world: &Handle) -> Vec<u64> {
    let mut queue = boot_saves(world).await.idle;
    let mut ids = Vec::new();
    while let Some(run) = queue.due(0) {
        queue.ack(run.session_id);
        ids.push(run.session_id);
    }
    ids
}

/// The module from one boot to the next.
struct Module {
    world: Handle,
    car: Car<TestBoard>,
    saves: Saves<TestBoard>,
    journal: Journal<TestBoard>,
    budget: DataBudgetGovernor,
    /// The alerts and records of this boot.
    alerts: Vec<u64>,
    records: Vec<u64>,
}

impl Module {
    /// Boots with this flash. The power fails at the write after the next `writes`, which can be
    /// one of the boot.
    async fn boot(flash: Vec<u8>, writes: Option<u32>, epoch: u32, owner: &mut Owner) -> Self {
        let (world, mut car) = parked_car().await;
        world.flash.replace(flash);
        world.flash_fails_after.set(writes);

        let mut store = sec_store(&world);
        let mut state = store.load().await.expect("a readable state");
        let (saved, used) = owner.counters;
        assert!(
            (saved..=used).contains(&state.cmd_counter),
            "counter {} after {saved} was saved and {used} used",
            state.cmd_counter
        );
        // One used during a run is only in RAM until that ends.
        owner.counters = (state.cmd_counter, state.cmd_counter);
        car.state.trips = store.load_trips().await.expect("readable trips");
        owner.trips.check("trip", trip_ids(&car.state.trips));
        let runs = stored_runs(&world).await;
        owner.runs.check("run", runs.into_iter());

        state.begin_boot(epoch);
        let mut saves = Saves::open(state, store, false).await;
        let journal = Journal::open(Some(TestFlash(world.clone())), LOG, &car, &mut saves).await;
        let mut budget = DataBudgetGovernor::new(world.now_ms());
        let saved = saves.save_at_boot(&car, &mut budget).await;
        let module = Self {
            world,
            car,
            saves,
            journal,
            budget,
            alerts: Vec::new(),
            records: Vec::new(),
        };
        if module.has_power() {
            assert_eq!(saved, Ok(()));
            assert!(module.journal.log().is_some(), "the log does not open");
        }
        module
    }

    fn has_power(&self) -> bool {
        self.world.at_power_loss.borrow().is_none()
    }

    /// Alerts and records that wait in RAM.
    fn staged(&self) -> (usize, usize) {
        self.journal.log().unwrap().staged_counts()
    }

    fn held(&self) -> (u32, u32) {
        let log = self.journal.log().unwrap();
        (log.alert_count(), log.record_count())
    }

    /// One thing that happens to a module. Never so much at once that something has to be dropped.
    async fn step(&mut self, random: &mut impl FnMut(u32) -> u32, owner: &mut Owner) {
        let (held, staged) = (self.held(), self.staged());
        let (car, saves) = (&mut self.car, &mut self.saves);
        match random(32) {
            0..=5 => {
                self.keep_counter(owner).await;
            }
            6..=10 if held.0 < 40 && staged.0 < 8 => {
                let id = owner.next_id();
                let alert = AlertEvent::OtaCompleted {
                    firmware_version: id as u32,
                };
                let snapshot = TelemetrySnapshot::default();
                let kept = self.journal.alert(alert, snapshot, car, saves).await;
                if self.has_power() {
                    assert_eq!(kept, Ok(()));
                    self.alerts.push(id);
                }
            }
            11..=16 if held.1 < 100 && staged.1 < 32 => {
                let id = owner.next_id();
                let body = LogBody::Fix(fix(id as i32, 0));
                self.journal.record(body, car, saves).await;
                self.records.push(id);
            }
            17..=20 => {
                for _ in 0..=random(4) {
                    self.talk(owner).await;
                }
            }
            21 | 22 if car.state.trips.len() < 20 => {
                car.queue_trip(trip(owner.next_id() as u32));
            }
            23 => {
                if let Some(&TripRecord { trip_id, .. }) = car.state.trips.peek_oldest() {
                    car.state.trips.ack(trip_id);
                    car.state.trips_dirty = true;
                    owner.trips.handed_over.insert(trip_id.into());
                }
            }
            24 => {
                if let Some(run) = saves.idle.due(0) {
                    saves.idle.ack(run.session_id);
                    owner.runs.handed_over.insert(run.session_id);
                }
            }
            25 | 26 if !car.outputs_busy() && stored_runs(&self.world).await.len() >= 15 => {}
            25 if !car.outputs_busy() => {
                car.state.idle_done = Some(finished_run(owner.next_id()));
                saves.queue_idle(&mut car.state);
                saves.save_idle(car).await;
            }
            26 if !car.outputs_busy() => self.begin_run(owner).await,
            26 | 27 => {
                car.stop().await;
                run_for(car, &self.world, 5_000).await;
                saves.queue_idle(&mut car.state);
                saves.save_idle(car).await;
            }
            // Saved later, and the counter with it.
            28 => saves.edit(|state| state.low_battery_lockout ^= true),
            _ => self.save(owner).await,
        }
        if self.has_power() {
            self.note_saved_log(owner);
        }
    }

    /// What the log no longer keeps in RAM is in flash.
    fn note_saved_log(&self, owner: &mut Owner) {
        let (alerts, records) = self.staged();
        if alerts == 0 {
            owner.alerts.saved.extend(&self.alerts);
        }
        if records == 0 {
            owner.records.saved.extend(&self.records);
        }
    }

    async fn keep_counter(&mut self, owner: &mut Owner) -> Option<Counter> {
        let id = owner.next_id();
        owner.counters.1 = id;
        match self
            .saves
            .keep_counter(id, &self.car, &mut self.budget)
            .await
        {
            Kept::InFlash(counter) => {
                owner.counters.0 = counter.get();
                Some(counter)
            }
            Kept::InRam => {
                assert!(self.car.flash().is_none());
                None
            }
            _ => {
                assert!(!self.has_power());
                None
            }
        }
    }

    /// Nothing may be written until it ends.
    async fn begin_run(&mut self, owner: &mut Owner) {
        let Some(counter) = self.keep_counter(owner).await else {
            return;
        };
        if self.car.start(Some(counter), 900, false) == CommandOutcome::Confirmed {
            run_until_remote_running(&mut self.car, &self.world).await;
        }
    }

    /// Sends one packet, if there is one, and takes the answer.
    async fn talk(&mut self, owner: &mut Owner) {
        if !self.has_power() {
            return;
        }
        if let Some(packet) = self.journal.next_packet(&self.car, &mut self.budget).await {
            let ack = owner.receive(&packet);
            self.journal.on_ack(&ack, &self.car, &mut self.saves).await;
        }
        self.world.clock.advance(500);
    }

    /// What every pass of the main loop does.
    async fn save(&mut self, owner: &mut Owner) {
        self.saves.save_idle(&self.car).await;
        self.saves.save_due(&mut self.car, &mut self.budget).await;
        self.journal.keep(&mut self.car, &mut self.saves).await;
        if self.has_power() && self.car.flash().is_some() {
            owner.counters.0 = owner.counters.1;
            owner.trips.saved.extend(trip_ids(&self.car.state.trips));
            owner.runs.saved.extend(stored_runs(&self.world).await);
            assert!(!self.car.state.trips_dirty);
            assert_eq!(self.staged(), (0, 0));
        }
    }

    /// What is in flash when the power is gone: with the last write half done, or not begun.
    fn lose_power(self, write_begun: bool) -> Vec<u8> {
        let cut = self.world.at_power_loss.take();
        cut.map_or_else(
            || self.world.flash.take(),
            |[before, after]| if write_begun { after } else { before },
        )
    }
}

/// Prints how to repeat a failure.
struct Case(u64);

impl Drop for Case {
    fn drop(&mut self) {
        if std::thread::panicking() {
            std::eprintln!("failed with random({})", self.0);
        }
    }
}

#[test]
fn what_is_reported_as_saved_survives_every_power_loss() {
    block_on(async {
        for case in 0..CASES {
            let _case = Case(case);
            let mut random = random(case);
            let mut owner = Owner::default();
            let mut flash = new_world().flash.take();
            for _ in 0..BOOTS {
                // Often soon, to meet a boot too.
                let within = [5, 50, 500][random(3) as usize];
                let (writes, epoch) = (random(within), random(u32::MAX));
                let mut module = Module::boot(flash, Some(writes), epoch, &mut owner).await;
                let steps = random(200);
                for _ in 0..steps {
                    if !module.has_power() {
                        break;
                    }
                    module.step(&mut random, &mut owner).await;
                }
                flash = module.lose_power(random(2) == 0);
            }

            let mut module = Module::boot(flash, None, 1, &mut owner).await;
            while module.held() != (0, 0) {
                module.talk(&mut owner).await;
            }
            owner.check_received();
        }
    });
}
