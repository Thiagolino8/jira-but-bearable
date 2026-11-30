use std::io::{self, Read, Write};
use std::process::{Child, Output};
use std::time::{Duration, Instant};

/// The input and both output pipes can fill while a command is still running.
pub(crate) fn output(mut child: Child, input: Option<String>, timeout: Duration) -> io::Result<Output> {
    let writer = child.stdin.take().zip(input).map(|(mut stdin, body)| std::thread::spawn(move || stdin.write_all(body.as_bytes())));
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < timeout => std::thread::sleep(Duration::from_millis(50)),
            state => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(state.err().unwrap_or_else(|| io::ErrorKind::TimedOut.into()));
            }
        }
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    if let Some(writer) = writer {
        let input = writer.join().map_err(|_| io::Error::other("falha ao enviar a mensagem"))?;
        if status.success() {
            input?;
        }
    }
    Ok(Output { status, stdout, stderr })
}

fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut out);
        }
        out
    })
}
