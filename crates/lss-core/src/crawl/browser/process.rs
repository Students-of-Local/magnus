//! Hold the launcher and its helper scope while reading a rendered page.
use std::{io, process::ExitStatus};
use tokio::process::{ChildStdout, Command};

#[cfg(windows)]
type Child = Box<dyn process_wrap::tokio::ChildWrapper>;
#[cfg(not(windows))]
use tokio::process::Child;

pub(super) struct Renderer {
    child: Child,
    #[cfg(unix)]
    _group: Group,
}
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
            .map(|child| Self { child })
    }

    #[cfg(not(windows))]
    pub(super) fn spawn(mut command: Command) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let group = Group::new()?;
            let child = command
                .process_group(group.id)
                .kill_on_drop(false)
                .spawn()?;
            Ok(Self {
                child,
                _group: group,
            })
        }
        #[cfg(not(unix))]
        command
            .kill_on_drop(true)
            .spawn()
            .map(|child| Self { child })
    }

    pub(super) fn take_output(&mut self) -> Option<ChildStdout> {
        #[cfg(windows)]
        let out = self.child.stdout();
        #[cfg(not(windows))]
        let out = &mut self.child.stdout;
        out.take()
    }

    pub(super) async fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait().await
    }
}

#[cfg(unix)]
struct Group {
    control: std::os::unix::net::UnixStream,
    id: libc::pid_t,
}

#[cfg(unix)]
impl Group {
    fn new() -> io::Result<Self> {
        use std::{io::Read, os::fd::AsRawFd, os::unix::net::UnixStream, time::Duration};
        let (control, peer) = UnixStream::pair()?;
        control.set_read_timeout(Some(Duration::from_secs(2)))?;
        let fd = peer.as_raw_fd();
        // SAFETY: query signal state without modifying it. In the fork child
        // only use async-signal-safe operations and finish with _exit.
        let id = unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(libc::SIGCHLD, std::ptr::null(), &mut action) != 0 {
                return Err(io::Error::last_os_error());
            }
            if action.sa_sigaction == libc::SIG_IGN || action.sa_flags & libc::SA_NOCLDWAIT != 0 {
                return Err(io::Error::other("renderer requires child exit status"));
            }
            let limit = libc::sysconf(libc::_SC_OPEN_MAX);
            if limit <= 0 || limit > i32::MAX as _ {
                return Err(io::Error::other("no descriptor limit"));
            }
            let id = libc::fork();
            if id < 0 {
                return Err(io::Error::last_os_error());
            }
            if id == 0 {
                let mut signals: libc::sigset_t = std::mem::zeroed();
                libc::sigfillset(&mut signals);
                if libc::sigprocmask(libc::SIG_BLOCK, &signals, std::ptr::null_mut()) != 0
                    || libc::setpgid(0, 0) != 0
                    || libc::dup2(fd, 0) != 0
                {
                    libc::_exit(1);
                }
                // Do not retain unrelated application pipes, sockets or files.
                #[cfg(target_os = "linux")]
                let closed = libc::syscall(libc::SYS_close_range, 1u32, u32::MAX, 0u32) == 0;
                #[cfg(not(target_os = "linux"))]
                let closed = false;
                if !closed {
                    for i in 1..limit as i32 {
                        libc::close(i);
                    }
                }
                let mut ready = 1u8;
                if libc::write(0, (&raw const ready).cast(), 1) == 1 {
                    libc::read(0, (&raw mut ready).cast(), 1);
                }
                // Only the live group leader signals its own group. No PID
                // lookup, even if the host reaped the renderer or quit abruptly.
                libc::kill(0, libc::SIGKILL);
                libc::_exit(1);
            }
            id
        };
        drop(peer);
        let mut group = Self { control, id };
        let mut ready = [0];
        group.control.read_exact(&mut ready)?;
        Ok(group)
    }
}

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        let _ = self.control.shutdown(std::net::Shutdown::Both);
        let id = self.id;
        // Reap the short-lived leader outside the async I/O worker.
        let reap = move || {
            // SAFETY: wait only for our positive child ID. No signal by number.
            while unsafe { libc::waitpid(id, std::ptr::null_mut(), 0) } < 0
                && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
            {}
        };
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn_blocking(reap);
        } else {
            reap();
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
        if let Ok(code) = env::var("LSS_RENDER_TEST_EXIT") {
            println!("rendered");
            std::process::exit(code.parse().unwrap());
        }
        let Ok(value) = env::var("LSS_RENDER_TEST_PORT") else {
            return;
        };
        let port = value.parse::<u16>().unwrap();
        if env::var_os("LSS_RENDER_TEST_WORKER").is_none() {
            // Only the launcher owns this connection. Its exit closes it.
            let _exit =
                std::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).unwrap();
            drop(
                launcher(port)
                    .env("LSS_RENDER_TEST_WORKER", "1")
                    .spawn()
                    .unwrap(),
            );
            std::process::exit(0);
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

    async fn after_exit(socket: TcpListener) -> tokio::net::TcpStream {
        timeout(Duration::from_secs(8), async {
            let (mut exit, _) = socket.accept().await.unwrap();
            let (peer, _) = socket.accept().await.unwrap();
            assert!(!matches!(exit.read(&mut [0]).await, Ok(1..)));
            peer
        })
        .await
        .unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cleanup_survives_external_reaping() {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut command = launcher(socket.local_addr().unwrap().port());
        command
            .stdout(std::process::Stdio::piped())
            .env_remove("LSS_RENDER_TEST_WORKER");
        let job = super::Renderer::spawn(Command::from(command)).unwrap();
        let id = job.child.id().unwrap() as i32;
        let mut peer = after_exit(socket).await;
        peer.write_all(&[0]).await.unwrap();
        timeout(Duration::from_secs(3), async {
            // SAFETY: simulate an embedding host reaping just this launcher.
            loop {
                let got = unsafe { libc::waitpid(id, std::ptr::null_mut(), libc::WNOHANG) };
                if got != 0 {
                    assert_eq!(got, id);
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop(job);
        assert!(!matches!(
            timeout(Duration::from_secs(3), peer.read(&mut [0]))
                .await
                .unwrap(),
            Ok(1..)
        ));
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
        let mut peer = after_exit(socket).await;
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
    async fn preserve_success_and_nonzero_status() {
        let mut good = launcher(0);
        good.env("LSS_RENDER_TEST_EXIT", "0");
        let expected = good.output().unwrap().stdout;
        assert!(expected.ends_with(b"rendered\n"));
        assert_eq!(
            renderer_process(Command::from(good), "fixture", 6, 4096)
                .await
                .unwrap()
                .as_bytes(),
            expected
        );
        let mut failed = launcher(0);
        failed.env("LSS_RENDER_TEST_EXIT", "1");
        assert!(
            renderer_process(Command::from(failed), "fixture", 6, 4096)
                .await
                .unwrap_err()
                .to_string()
                .contains("did not finish successfully")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ignored_child_status_is_rejected_before_launch() {
        if env::var_os("LSS_IGNORED_CHILD_TEST").is_none() {
            assert!(std::process::Command::new(env::current_exe().unwrap())
                .args(["--exact","crawl::browser::process::tests::ignored_child_status_is_rejected_before_launch"])
                .env("LSS_IGNORED_CHILD_TEST","1").status().unwrap().success());
            return;
        }
        // SAFETY: only the disposable single-test child changes disposition.
        unsafe {
            libc::signal(libc::SIGCHLD, libc::SIG_IGN);
        }
        let mut command = launcher(0);
        command.env("LSS_RENDER_TEST_EXIT", "0");
        assert!(super::Renderer::spawn(Command::from(command)).is_err());
    }

    #[tokio::test]
    async fn writers_stop_on_timeout_overflow_and_cancellation() {
        tokio::join!(check("timeout"), check("overflow"), check("cancel"));
    }
}
