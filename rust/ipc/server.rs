use super::*;

struct Job(Header, Vec<u8>);

// A permit follows the job through both queues until its response is sent.
// Thus neither queue can exceed SLOTS * depth, even with multiple producers.
struct Queue {
    jobs: Mutex<VecDeque<Job>>,
    ready: Condvar,
}
impl Queue {
    fn new(cap: usize) -> Self {
        Self {
            jobs: Mutex::new(VecDeque::with_capacity(cap)),
            ready: Condvar::new(),
        }
    }
    fn push(&self, job: Job) {
        self.jobs.lock().unwrap().push_back(job);
        self.ready.notify_one();
    }
    fn pop(&self, ctl: &Control) -> Option<Job> {
        let mut q = self.jobs.lock().unwrap();
        while ctl.running() {
            if let Some(job) = q.pop_front() {
                return Some(job);
            }
            q = self.ready.wait_timeout(q, POLL).unwrap().0;
        }
        None
    }
}

fn receive(c: Config, ctl: &Control, jobs: &Queue, done: &Queue) -> Status {
    let mut bye = 0;
    let mut received = [0u64; SLOTS];
    while ctl.running() {
        ok(unsafe { farm_acquire() })?;
        let mut data = vec![0; c.bytes()];
        let mut h = Header::recv(&mut data)?;
        let i = (h.id - 1) as usize;
        let allowed = c.clients == 0 || h.id <= c.clients;
        if h.kind == BYE && h.len == 0 {
            ok(unsafe { farm_release() })?;
            if !allowed
                || h.checksum != checksum(&[])
                || (c.count != 0 && received[i] != u64::from(c.total()))
            {
                return Err(());
            }
            bye |= 1 << i;
            if c.clients != 0 && bye == (1 << c.clients) - 1 {
                ctl.stop(false);
            }
        } else if h.valid(c, REQ, &data)
            && allowed
            && (c.count == 0 || h.seq < c.total())
            && bye & (1 << i) == 0
        {
            received[i] += 1;
            jobs.push(Job(h, data));
        } else {
            h.kind = ERR;
            h.len = 0;
            h.checksum = checksum(&[]);
            done.push(Job(h, Vec::new()));
        }
    }
    Ok(())
}

fn work(ctl: &Control, jobs: &Queue, done: &Queue) -> Status {
    while let Some(Job(mut h, data)) = jobs.pop(ctl) {
        let mut out = vec![0; data.len()];
        let filter = [Filter::Gray, Filter::Blur, Filter::Edge][h.filter as usize];
        apply(filter, &data, &mut out, h.width as usize, h.height as usize).map_err(|_| ())?;
        h.kind = RESP;
        h.checksum = checksum(&out);
        done.push(Job(h, out));
    }
    Ok(())
}

fn respond(c: Config, ctl: &Control, done: &Queue) -> Status {
    let mut warmed = [0; SLOTS];
    let mut held = Vec::with_capacity(SLOTS);
    let mut responses = 0u64;
    while let Some(Job(h, data)) = done.pop(ctl) {
        let i = (h.id - 1) as usize;
        if c.meter != 0 && h.seq < c.warmup && h.kind == RESP {
            warmed[i] += 1;
            if warmed[i] == c.warmup {
                held.push(Job(h, data));
                if held.len() == c.clients as usize {
                    held.sort_by_key(|job| job.0.id);
                    ok(unsafe { farm_start() })?;
                    for Job(header, buf) in held.drain(..) {
                        header.send(&buf, false)?;
                        ok(unsafe { farm_release() })?;
                    }
                }
                continue;
            }
        }
        let sent = h.send(&data, true)?;
        drop(data);
        ok(unsafe { farm_release() })?;
        if sent && h.seq >= c.warmup && h.kind == RESP {
            responses += 1;
            if c.meter != 0 && responses == u64::from(c.clients) * u64::from(c.count) {
                ok(unsafe { farm_end() })?;
            }
        }
    }
    println!("server: responses={responses}");
    Ok(())
}

pub(super) fn run(c: Config, ctl: &Control) {
    let cap = SLOTS * c.depth as usize;
    let jobs = Queue::new(cap);
    let done = Queue::new(cap);
    thread::scope(|scope| {
        ctl.spawn(scope, || respond(c, ctl, &done));
        for _ in 0..c.workers {
            if !ctl.running() {
                break;
            }
            ctl.spawn(scope, || work(ctl, &jobs, &done));
        }
        ctl.spawn(scope, || receive(c, ctl, &jobs, &done));
        ctl.monitor();
        jobs.ready.notify_all();
        done.ready.notify_all();
    });
}
