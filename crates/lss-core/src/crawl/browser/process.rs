//! Hold the launcher and its helper scope while reading a rendered page.
use std::{io, process::ExitStatus};
use tokio::process::{ChildStdout, Command};

#[cfg(windows)]
type Child = Box<dyn process_wrap::tokio::ChildWrapper>;
#[cfg(not(windows))]
use tokio::process::Child;

pub(super) struct Renderer(Child);
impl Renderer {
    #[cfg(windows)]
    pub(super) fn spawn(command: Command) -> io::Result<Self> {
        use process_wrap::tokio::{CommandWrap, JobObject, KillOnDrop};
        // Assign the suspended child before its first instruction. If setup
        // fails the wrapper terminates it instead of launching it unprotected.
        CommandWrap::from(command)
            .wrap(KillOnDrop)
            .wrap(JobObject)
            .spawn()
            .map(Self)
    }

    #[cfg(not(windows))]
    pub(super) fn spawn(mut command: Command) -> io::Result<Self> {
        #[cfg(unix)]
        command.process_group(0);
        command.kill_on_drop(true).spawn().map(Self)
    }

    pub(super) fn take_output(&mut self) -> Option<ChildStdout> {
        #[cfg(windows)]
        let out = self.0.stdout();
        #[cfg(not(windows))]
        let out = &mut self.0.stdout;
        out.take()
    }

    pub(super) async fn wait(&mut self) -> io::Result<ExitStatus> {
        self.0.wait().await
    }
}

#[cfg(unix)]
impl Drop for Renderer {
    fn drop(&mut self) {
        use rustix::process::{Pid, Signal, kill_process_group};
        // Drain stdout before waiting. A launcher that leaves a writer
        // behind is still unreaped. Tokio clears the ID on successful wait.
        if let Some(id) = self.0.id().filter(|&id| id > 1)
            && let Some(pid) = Pid::from_raw(id as i32)
        {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::super::renderer_process;
    use std::{env, time::Duration};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        process::Command,
        time::timeout,
    };

    fn launcher(port: u16) -> std::process::Command {
        let mut cmd = std::process::Command::new(env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "crawl::browser::process::tests::member",
            "--nocapture",
        ])
        .env("LSS_RENDER_TEST_PORT", port.to_string());
        cmd
    }

    #[test]
    fn member() {
        use std::io::{Read, Write};
        let Ok(value) = env::var("LSS_RENDER_TEST_PORT") else {
            return;
        };
        let port = value.parse::<u16>().unwrap();
        if env::var_os("LSS_RENDER_TEST_WORKER").is_none() {
            // Deliberately exit before the writer, as a browser launcher can.
            drop(
                launcher(port)
                    .env("LSS_RENDER_TEST_WORKER", "1")
                    .spawn()
                    .unwrap(),
            );
            return;
        }
        let mut pin = std::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).unwrap();
        pin.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        let mut signal = [0];
        pin.read_exact(&mut signal).unwrap();
        if signal[0] == 1 {
            let _ = std::io::stdout().write_all(&[b'x'; 65536]);
        }
        // Keep the inherited pipe open. Even on test failure the peer closes.
        let _ = pin.read(&mut signal);
    }

    async fn check(mode: &str) {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut command = launcher(socket.local_addr().unwrap().port());
        command.env_remove("LSS_RENDER_TEST_WORKER");
        let seconds = if mode == "timeout" { 5 } else { 12 };
        let run = tokio::spawn(renderer_process(
            Command::from(command),
            "fixture",
            seconds,
            4096,
        ));
        let (mut peer, _) = timeout(Duration::from_secs(8), socket.accept())
            .await
            .unwrap()
            .unwrap();
        peer.write_all(&[u8::from(mode == "overflow")])
            .await
            .unwrap();
        if mode == "cancel" {
            run.abort();
        }
        let result = timeout(Duration::from_secs(8), run).await.unwrap();
        match mode {
            "cancel" => assert!(result.unwrap_err().is_cancelled()),
            "overflow" => assert!(
                result
                    .unwrap()
                    .unwrap_err()
                    .to_string()
                    .contains("byte limit")
            ),
            _ => assert!(
                result
                    .unwrap()
                    .unwrap_err()
                    .to_string()
                    .contains("timed out")
            ),
        }
        let read = timeout(Duration::from_secs(3), peer.read(&mut [0]))
            .await
            .expect("renderer worker survived the request");
        assert!(!matches!(read, Ok(1..)));
    }

    #[tokio::test]
    async fn writers_stop_on_timeout_overflow_and_cancellation() {
        tokio::join!(check("timeout"), check("overflow"), check("cancel"));
    }
}
