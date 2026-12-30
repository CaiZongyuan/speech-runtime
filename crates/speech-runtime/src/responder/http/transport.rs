//! Interrupt reads below Rustls so a stalled handshake, header or partial SSE
//! line cannot hold the responder worker until the request deadline.
//! DNS, TCP connect and in-flight writes still use ureq's timeouts.
use crate::Ticket;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use ureq::config::Config;
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{
    Buffers, ConnectProxyConnector, ConnectionDetails, Connector, Either, NextTimeout,
    RustlsConnector, TcpConnector, Transport,
};
use ureq::{Agent, Error};

const READ_POLL: Duration = Duration::from_millis(20);

pub(super) fn agent(config: Config) -> (Agent, Cancellation) {
    let cancellation = Cancellation::default();
    // ureq 3.1.4's CONNECT/TCP/Rustls chain, with polling only on the raw socket.
    let connector = ConnectProxyConnector::default()
        .chain(InterruptibleTcp(cancellation.clone()))
        .chain(RustlsConnector::default());
    let agent = Agent::with_parts(config, connector, DefaultResolver::default());
    (agent, cancellation)
}

// HttpResponder::stream takes &mut self. A pooled socket must consult the
// current request's ticket, even if a previous generation opened it.
#[derive(Clone, Debug, Default)]
pub(super) struct Cancellation(Arc<Mutex<Option<Ticket>>>);

impl Cancellation {
    #[must_use]
    pub(super) fn bind(&mut self, ticket: &Ticket) -> impl Drop + '_ {
        struct Binding<'a>(&'a Mutex<Option<Ticket>>);
        impl Drop for Binding<'_> {
            fn drop(&mut self) {
                *self.0.lock().unwrap() = None;
            }
        }
        *self.0.lock().unwrap() = Some(ticket.clone());
        Binding(&self.0)
    }

    fn check(&self) -> Result<(), Error> {
        let ticket = self.0.lock().unwrap();
        if ticket.as_ref().is_none_or(Ticket::is_cancelled) {
            // stream checks the ticket before mapping any transport error.
            return Err(Error::ConnectionFailed);
        }
        Ok(())
    }
}

#[derive(Debug)]
struct InterruptibleTcp(Cancellation);

impl<T: Transport> Connector<T> for InterruptibleTcp {
    type Out = Either<T, Socket>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<T>,
    ) -> Result<Option<Self::Out>, Error> {
        self.0.check()?;
        if let Some(tunnel) = chained {
            // CONNECT ran this chain recursively to open the proxy socket.
            return Ok(Some(Either::A(tunnel)));
        }
        let tcp = TcpConnector::default().connect(details, None::<()>)?;
        Ok(tcp.map(|inner| {
            Either::B(Socket {
                inner,
                cancellation: self.0.clone(),
            })
        }))
    }
}

#[derive(Debug)]
struct Socket {
    inner: <TcpConnector as Connector>::Out,
    cancellation: Cancellation,
}

impl Transport for Socket {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        self.cancellation.check()?;
        self.inner.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        let start = Instant::now();
        loop {
            self.cancellation.check()?;
            let remaining = timeout.after.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err(Error::Timeout(timeout.reason));
            }
            let poll = NextTimeout {
                after: remaining.min(READ_POLL).into(),
                ..timeout
            };
            // A timed-out TCP read appended no bytes. Retry only that read,
            // never a write or the request, and keep the original deadline.
            match self.inner.await_input(poll) {
                Err(Error::Timeout(_)) if remaining > READ_POLL => continue,
                result => return result,
            }
        }
    }

    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }
}

#[cfg(test)]
mod tests {
    use crate::responder::{HttpResponder, Responder, ResponseError};
    use crate::{Policy, Scheduler, SessionId};
    use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    const TIMEOUT: Duration = Duration::from_secs(5);
    const JOIN_LIMIT: Duration = Duration::from_millis(500);
    const PAUSE: Duration = Duration::from_millis(90);
    const STATUS: &str = "HTTP/1.1 200 OK\r\n";
    const HEADERS: &str = "Content-Type: text/event-stream\r\nConnection: close\r\n\r\n";
    const FIRST: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n\n";

    fn loopback(scheme: &str, timeout: Duration) -> (TcpListener, HttpResponder) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("{scheme}://{}/chat", listener.local_addr().unwrap());
        let client = HttpResponder::new(&endpoint, "test", None, timeout).unwrap();
        (listener, client)
    }

    fn accept(listener: &TcpListener) -> TcpStream {
        listener.set_nonblocking(true).unwrap();
        let start = Instant::now();
        loop {
            match listener.accept() {
                Ok((peer, _)) => {
                    peer.set_nonblocking(false).unwrap();
                    peer.set_read_timeout(Some(TIMEOUT)).unwrap();
                    return peer;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock && start.elapsed() < TIMEOUT => {
                    thread::sleep(Duration::from_millis(1));
                }
                Err(e) => panic!("loopback accept failed: {e}"),
            }
        }
    }

    fn read_post(peer: &TcpStream) {
        let mut reader = BufReader::new(peer);
        for line in reader.by_ref().lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        let mut bodies =
            serde_json::Deserializer::from_reader(reader).into_iter::<serde_json::Value>();
        assert!(bodies.next().unwrap().unwrap().is_object());
    }

    fn interrupt(
        scheme: &str,
        stall: impl FnOnce(&mut TcpStream, &mpsc::Receiver<String>),
    ) -> (TcpListener, HttpResponder, Scheduler) {
        let (listener, mut client) = loopback(scheme, TIMEOUT);
        let mut scheduler = Scheduler::new(1, 0, 1).unwrap();
        let ticket = scheduler
            .submit(SessionId(1), Policy::Queue)
            .unwrap()
            .ticket;
        let (send, deltas) = mpsc::sync_channel(2);
        thread::scope(|scope| {
            let worker = scope.spawn(|| {
                client.stream(&ticket, "input", &mut |text| {
                    send.try_send(text.to_owned()).unwrap();
                    Ok(())
                })
            });
            let mut peer = accept(&listener);
            stall(&mut peer, &deltas);
            // Let the worker enter a blocking read. Keep the peer open and silent through join.
            thread::sleep(PAUSE);
            assert!(!worker.is_finished());
            let start = Instant::now();
            scheduler.cancel(ticket.id());
            assert_eq!(worker.join().unwrap(), Err(ResponseError::Cancelled));
            let latency = start.elapsed();
            eprintln!(
                "{} cancellation to join {latency:?}",
                thread::current().name().unwrap_or("HTTP")
            );
            assert!(latency < JOIN_LIMIT, "worker took {latency:?} to exit");
            assert!(deltas.try_recv().is_err());
        });
        scheduler.release(ticket.id()).unwrap();
        (listener, client, scheduler)
    }

    #[test]
    fn interrupts_a_stalled_response_header_read() {
        interrupt("http", |peer, _| read_post(peer));
    }

    #[test]
    fn interrupts_a_partial_sse_line_then_streams_the_next_turn_across_pauses() {
        let (listener, mut client, mut scheduler) = interrupt("http", |peer, deltas| {
            read_post(peer);
            write!(peer, "{STATUS}{HEADERS}{FIRST}data: {{").unwrap();
            assert_eq!(deltas.recv_timeout(TIMEOUT).unwrap(), "first");
        });

        let ticket = scheduler
            .submit(SessionId(1), Policy::Queue)
            .unwrap()
            .ticket;
        thread::scope(|scope| {
            scope.spawn(|| {
                let mut peer = accept(&listener);
                read_post(&peer);
                peer.write_all(STATUS.as_bytes()).unwrap();
                thread::sleep(PAUSE);
                write!(peer, "{HEADERS}{FIRST}da").unwrap();
                thread::sleep(PAUSE);
                peer.write_all(b"ta: [DONE]\n\n").unwrap();
            });
            let mut deltas = Vec::new();
            client
                .stream(&ticket, "next", &mut |text| {
                    deltas.push(text.to_owned());
                    Ok(())
                })
                .unwrap();
            assert_eq!(deltas, ["first"]);
        });
    }

    #[test]
    fn interrupts_a_stalled_tls_handshake() {
        interrupt("https", |peer, _| {
            let mut record = [0; 1];
            peer.read_exact(&mut record).unwrap();
            assert_eq!(record, [22], "expected a TLS handshake");
        });
    }

    #[test]
    fn polling_preserves_the_request_timeout() {
        let (listener, mut client) = loopback("http", Duration::from_millis(300));
        let mut scheduler = Scheduler::new(1, 0, 1).unwrap();
        let ticket = scheduler
            .submit(SessionId(1), Policy::Queue)
            .unwrap()
            .ticket;
        let (send, result) = mpsc::sync_channel(1);
        thread::scope(|scope| {
            let start = Instant::now();
            scope.spawn(|| {
                let response = client.stream(&ticket, "input", &mut |_| panic!());
                let _ = send.send(response);
            });
            let peer = accept(&listener);
            read_post(&peer);
            assert_eq!(
                result.recv_timeout(Duration::from_secs(2)).unwrap(),
                Err(ResponseError::Transport("request timed out".into()))
            );
            assert!(start.elapsed() >= Duration::from_millis(250));
        });
    }
}
