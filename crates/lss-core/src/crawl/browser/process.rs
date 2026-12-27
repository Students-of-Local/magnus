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
    pub(super) group: Group,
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
            let group = Group::attach(&mut command)?;
            let child = command.kill_on_drop(false).spawn()?;
            Ok(Self { child, group })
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
pub(super) struct Group {
    control: std::os::unix::net::UnixStream,
}

#[cfg(unix)]
impl Group {
    // Half-close first. The monitor never sends data. EOF tells us it
    // has released its socket after requesting termination of the group.
    // Drop still initiates cleanup if the caller cancels either future.
    pub(super) async fn stop(&self) -> io::Result<()> {
        use std::time::Duration;
        use tokio::io::AsyncReadExt;
        self.control.shutdown(std::net::Shutdown::Write)?;
        self.control.set_nonblocking(true)?;
        let mut socket = tokio::net::UnixStream::from_std(self.control.try_clone()?)?;
        match tokio::time::timeout(Duration::from_millis(500), socket.read(&mut [0])).await?? {
            0 => Ok(()),
            _ => Err(io::Error::other("unexpected renderer monitor output")),
        }
    }

    fn attach(command: &mut Command) -> io::Result<Self> {
        use std::{os::fd::AsRawFd, os::unix::net::UnixStream};
        let (control, socket) = UnixStream::pair()?;
        // The launcher's stdio setup can replace descriptors zero through two.
        let peer = rustix::io::fcntl_dupfd_cloexec(&socket, 3)?;
        // SAFETY: read process settings into correctly typed local storage.
        let limit = unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(libc::SIGCHLD, std::ptr::null(), &mut action) != 0 {
                return Err(io::Error::last_os_error());
            }
            if action.sa_sigaction == libc::SIG_IGN || action.sa_flags & libc::SA_NOCLDWAIT != 0 {
                return Err(io::Error::other("renderer requires child exit status"));
            }
            let mut limits: libc::rlimit = std::mem::zeroed();
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) != 0 {
                return Err(io::Error::last_os_error());
            }
            i32::try_from(limits.rlim_max).unwrap_or(1 << 20)
        };
        // Resolve before fork. Prefer POSIX _Fork so the monitor never runs
        // application pthread_atfork callbacks a second time where supported.
        type Fork = unsafe extern "C" fn() -> libc::pid_t;
        // SAFETY: POSIX _Fork has the same C signature as fork.
        let fork: Fork = unsafe {
            let symbol = libc::dlsym(libc::RTLD_DEFAULT, c"_Fork".as_ptr());
            if symbol.is_null() {
                libc::fork
            } else {
                std::mem::transmute::<*mut libc::c_void, Fork>(symbol)
            }
        };
        command.process_group(0);
        // SAFETY: do not allocate, run destructors or touch the host runtime
        // after fork. The monitor inherits the already isolated renderer group.
        unsafe {
            command.pre_exec(move || {
                if libc::getpgrp() != libc::getpid() {
                    return Err(io::Error::from_raw_os_error(libc::EPERM));
                }
                let fd = peer.as_raw_fd();
                let id = fork();
                if id < 0 {
                    return Err(io::Error::last_os_error());
                }
                if id > 0 {
                    return Ok(());
                }
                let mut signals: libc::sigset_t = std::mem::zeroed();
                libc::sigfillset(&mut signals);
                if libc::sigprocmask(libc::SIG_BLOCK, &signals, std::ptr::null_mut()) != 0
                    || libc::dup2(fd, 0) != 0
                {
                    libc::kill(0, libc::SIGKILL);
                    libc::_exit(1);
                }
                // Do not retain unrelated application pipes, sockets or files.
                #[cfg(target_os = "linux")]
                let closed = libc::syscall(libc::SYS_close_range, 1u32, u32::MAX, 0u32) == 0;
                #[cfg(not(target_os = "linux"))]
                let closed = false;
                if !closed {
                    // Large hard limits can take longer to sweep than
                    // a whole render. Check for shutdown between batches.
                    let mut watch = libc::pollfd {
                        fd: 0,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    for i in 1..limit {
                        libc::close(i);
                        if i % 512 == 0 && libc::poll(&mut watch, 1, 0) > 0 {
                            break;
                        }
                    }
                }
                let mut byte = 0u8;
                libc::read(0, (&raw mut byte).cast(), 1);
                // The monitor belongs to the launcher. No deferred PID
                // operation in the embedding host, even after external reaping.
                libc::kill(0, libc::SIGKILL);
                libc::_exit(1);
            });
        }
        Ok(Self { control })
    }
}

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        let _ = self.control.shutdown(std::net::Shutdown::Both);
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
    #[test]
    fn reaping_the_group_leader_does_not_queue_a_second_pid_wait() {
        tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (started, ready) = tokio::sync::oneshot::channel();
                let (release, hold) = std::sync::mpsc::channel();
                let occupied = tokio::task::spawn_blocking(move || {
                    started.send(()).unwrap();
                    hold.recv_timeout(Duration::from_secs(20))
                });
                timeout(Duration::from_secs(3), ready)
                    .await
                    .unwrap()
                    .unwrap();
                cleanup_survives_external_reaping().await;
                release.send(()).unwrap();
                occupied.await.unwrap().unwrap();
            });
    }

    #[cfg(unix)]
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
            // SAFETY: reap the leader of this test launcher group as its host.
            loop {
                let got = unsafe { libc::waitpid(-id, std::ptr::null_mut(), libc::WNOHANG) };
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
        let mut baseline = Command::from(launcher(0));
        baseline.env("LSS_RENDER_TEST_EXIT", "0").kill_on_drop(true);
        let expected = timeout(Duration::from_secs(6), baseline.output())
            .await
            .unwrap()
            .unwrap()
            .stdout;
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
            let mut cmd = Command::new(env::current_exe().unwrap());
            cmd.args([
                "--exact",
                "crawl::browser::process::tests::ignored_child_status_is_rejected_before_launch",
            ])
            .env("LSS_IGNORED_CHILD_TEST", "1")
            .kill_on_drop(true);
            assert!(
                timeout(Duration::from_secs(6), cmd.status())
                    .await
                    .unwrap()
                    .unwrap()
                    .success()
            );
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

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_waits_for_monitor_close_without_blocking_the_runtime() {
        use std::os::unix::net::UnixStream;
        let (control, peer) = UnixStream::pair().unwrap();
        peer.set_nonblocking(true).unwrap();
        let mut monitor = tokio::net::UnixStream::from_std(peer).unwrap();
        let group = super::Group { control };
        let stop = group.stop();
        tokio::pin!(stop);
        let mut byte = [0];
        tokio::select! {
            biased;
            result = &mut stop => panic!("completed before monitor closed: {result:?}"),
            result = monitor.read(&mut byte) => assert_eq!(result.unwrap(), 0),
        }
        drop(monitor);
        stop.await.unwrap();
    }

    #[tokio::test]
    async fn writers_stop_on_timeout_overflow_and_cancellation() {
        tokio::join!(check("timeout"), check("overflow"), check("cancel"));
    }
}
