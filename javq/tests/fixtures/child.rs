use std::io::{self, Write};
use std::time::Duration;

fn main() {
    if std::env::args().nth(1).as_deref()==Some("--version"){
        println!("mock 0.13.0");
        return;
    }
    let args=std::env::args().collect::<Vec<_>>();
    assert_eq!(args[1],"--input");
    assert_eq!(args[3],"--output");
    assert!(std::path::Path::new(&args[2]).is_file());
    print!("\x1b[Ainstallation: 100%|\rLTX 1/4 scan: 50%|#| 50/100\r");
    io::stdout().flush().unwrap();
    eprint!("LTX 3/4 denoise: 20%|#| 20/100\r");
    match args.last().unwrap().as_str(){
        "wait"=>std::thread::sleep(Duration::from_secs(25)),
        "brief"=>std::thread::sleep(Duration::from_millis(1200)),
        "fail"=>std::process::exit(7),
        _=>{}
    }
    eprint!("LTX 4/4 compose: 100%|#| 100/100");
}
