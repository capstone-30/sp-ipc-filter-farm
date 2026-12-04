use ipc_filter_farm::{apply, controlled, Filter::*};
use std::{
    hint::black_box,
    io::{self, Read, Write},
    time::Instant,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 6 {
        return Err("expected width height filter warmup iterations variant".into());
    }
    let w: usize = args[0].parse()?;
    let h: usize = args[1].parse()?;
    let filter = *[Gray, Blur, Edge]
        .get(args[2].parse::<usize>()?)
        .ok_or("bad filter")?;
    let warm: usize = args[3].parse()?;
    let count: usize = args[4].parse()?;
    if !(1..=2048).contains(&w)
        || !(1..=2048).contains(&h)
        || warm > 1000000
        || !(1..=1000000).contains(&count)
    {
        return Err("bad dimensions or count".into());
    }
    let run = match args[5].as_str() {
        "controlled" => controlled,
        "idiomatic" => apply,
        _ => return Err("bad variant".into()),
    };
    let mut src = Vec::new();
    io::stdin()
        .take((w * h * 3 + 1) as u64)
        .read_to_end(&mut src)?;
    let mut dst = vec![0; w * h * 3];
    let mut start = Instant::now();
    for i in 0..warm + count {
        if i == warm {
            start = Instant::now();
        }
        run(filter, black_box(src.as_slice()), &mut dst, w, h)?;
        black_box(dst.as_slice());
    }
    eprintln!("{}", start.elapsed().as_nanos());
    io::stdout().write_all(&dst)?;
    Ok(())
}
