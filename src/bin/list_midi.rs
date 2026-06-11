use midir::MidiInput;

fn main() {
    match MidiInput::new("SvetD MIDI Lister") {
        Ok(midi_in) => {
            println!("\n=== Available MIDI Input Ports ===");
            let ports = midi_in.ports();
            if ports.is_empty() {
                println!("No MIDI input ports found.");
            } else {
                for (i, p) in ports.iter().enumerate() {
                    match midi_in.port_name(p) {
                        Ok(name) => println!("  [{}] {}", i, name),
                        Err(e) => println!("  [{}] Error getting name: {}", i, e),
                    }
                }
            }
            println!("==================================\n");
        }
        Err(e) => {
            eprintln!("Error initializing MIDI input: {}", e);
        }
    }
}
