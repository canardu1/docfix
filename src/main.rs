mod app;
mod pipeline;

use objc2::runtime::ProtocolObject;
use objc2_app_kit::NSApplication;
use objc2_foundation::{MainThreadMarker, NSString, NSURL};

use app::{build_main_menu, encode_rep_to_file, create_bitmap_rep_pub, AppDelegate};

fn main() {
    let mtm = MainThreadMarker::new().expect("l'app deve partire sul main thread");

    // CLI mode: `aggiusta-documenti <input> <output>`
    // Useful for tests and batch. With no arguments the GUI starts.
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 {
        let input = &args[1];
        let output = &args[2];
        std::process::exit(run_cli(input, output));
    }

    let app = NSApplication::sharedApplication(mtm);
    let delegate = AppDelegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    build_main_menu(mtm, &delegate);

    app.run();
}

fn run_cli(input: &str, output: &str) -> i32 {
    let in_url = NSURL::fileURLWithPath(&NSString::from_str(input));
    match pipeline::process_document(&in_url) {
        Ok((doc, _)) => {
            if let Some(c) = &doc.corners {
                eprintln!(
                    "corners: tl=({:.3},{:.3}) tr=({:.3},{:.3}) br=({:.3},{:.3}) bl=({:.3},{:.3})",
                    c.top_left.x, c.top_left.y, c.top_right.x, c.top_right.y,
                    c.bottom_right.x, c.bottom_right.y, c.bottom_left.x, c.bottom_left.y
                );
            }
            let rep = unsafe { create_bitmap_rep_pub(&doc.pixels, doc.width, doc.height) };
            let Some(rep) = rep else {
                eprintln!("error: bitmap creation failed");
                return 1;
            };
            let out_url = NSURL::fileURLWithPath(&NSString::from_str(output));
            match encode_rep_to_file(&rep, &out_url) {
                Ok(()) => {
                    println!(
                        "ok: {}x{} -> {} (edges detected: {})",
                        doc.width,
                        doc.height,
                        output,
                        !doc.fallback_full_frame
                    );
                    0
                }
                Err(e) => {
                    eprintln!("save error: {e}");
                    1
                }
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}
