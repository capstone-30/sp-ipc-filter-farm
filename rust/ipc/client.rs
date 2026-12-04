use super::*;

struct State {
    sent: Vec<u64>,
    completed: u32,
    first: u64,
    last: u64,
    success: bool,
}
struct Progress {
    state: Mutex<State>,
    changed: Condvar,
}
impl Progress {
    fn wait(&self, ctl: &Control, goal: u32) -> Status {
        let mut s = self.state.lock().unwrap();
        while s.completed < goal && ctl.running() {
            s = self.changed.wait_timeout(s, POLL).unwrap().0;
        }
        if ctl.running() {
            Ok(())
        } else {
            Err(())
        }
    }
    fn stats(&self, c: Config, ctl: &Control) -> Status {
        let mut next = Instant::now() + Duration::from_secs(1);
        let mut s = self.state.lock().unwrap();
        while ctl.running() && s.completed < c.total() {
            s = self.changed.wait_timeout(s, POLL).unwrap().0;
            if c.quiet == 0 && Instant::now() >= next {
                println!(
                    "client {}: {}/{}",
                    c.id,
                    s.completed.saturating_sub(c.warmup),
                    c.count
                );
                next = Instant::now() + Duration::from_secs(1);
            }
        }
        Ok(())
    }
    fn send(&self, c: Config, ctl: &Control, src: &[u8], sum: u32) -> Status {
        let mut h = Header {
            magic: MAGIC,
            kind: REQ,
            id: c.id,
            filter: c.filter,
            width: c.size,
            height: c.size,
            channels: 3,
            len: src.len() as u32,
            checksum: sum,
            ..Header::default()
        };
        for seq in 0..c.total() {
            if seq == c.warmup {
                self.wait(ctl, c.warmup)?;
                if c.warmup == 0 {
                    ok(unsafe { farm_start() })?;
                }
            }
            ok(unsafe { farm_acquire() })?;
            h.seq = seq;
            let mut s = self.state.lock().unwrap();
            h.sent = unsafe { farm_now() };
            s.sent[seq as usize] = h.sent;
            if seq == c.warmup {
                s.first = h.sent;
            }
            drop(s);
            h.send(src, false)?;
        }
        self.wait(ctl, c.total())?;
        h.kind = BYE;
        h.len = 0;
        h.checksum = checksum(&[]);
        h.send(&[], false)?;
        self.state.lock().unwrap().success = true;
        ctl.stop(false);
        Ok(())
    }
    fn receive(&self, c: Config, output: &mut [u8], rtt: &mut [u64]) -> Status {
        for completed in 1..=c.total() {
            let h = Header::recv(output)?;
            if !h.valid(c, RESP, output)
                || h.id != c.id
                || h.filter != c.filter
                || h.seq >= c.total()
            {
                return Err(());
            }
            let mut s = self.state.lock().unwrap();
            let sent = &mut s.sent[h.seq as usize];
            if *sent == 0 || *sent != h.sent {
                return Err(());
            }
            let end = unsafe { farm_now() };
            let elapsed = end.checked_sub(*sent).ok_or(())?;
            *sent = 0;
            if h.seq >= c.warmup {
                rtt[(h.seq - c.warmup) as usize] = elapsed;
                s.last = end;
            }
            s.completed = completed;
            if completed == c.warmup {
                ok(unsafe { farm_start() })?;
            }
            if completed == c.total() {
                ok(unsafe { farm_end() })?;
            }
            ok(unsafe { farm_release() })?;
            self.changed.notify_all();
        }
        Ok(())
    }
}

pub(super) fn run(c: Config, ctl: &Control, src: &[u8]) -> Status {
    let p = Progress {
        state: Mutex::new(State {
            sent: vec![0; c.total() as usize],
            completed: 0,
            first: 0,
            last: 0,
            success: false,
        }),
        changed: Condvar::new(),
    };
    let mut output = vec![0; src.len()];
    let mut rtt = vec![0; c.count as usize];
    let sum = checksum(src);
    thread::scope(|scope| {
        ctl.spawn(scope, || p.receive(c, &mut output, &mut rtt));
        ctl.spawn(scope, || p.stats(c, ctl));
        ctl.spawn(scope, || p.send(c, ctl, src, sum));
        ctl.monitor();
        p.changed.notify_all();
    });
    let s = p.state.into_inner().map_err(|_| ())?;
    if s.success {
        // All workers joined. C can sort the count RTT samples in place and
        // persist the last validated RGB buffer without concurrent access.
        ok(unsafe { farm_report(rtt.as_mut_ptr(), s.first, s.last, output.as_ptr()) })?;
    }
    Ok(())
}
