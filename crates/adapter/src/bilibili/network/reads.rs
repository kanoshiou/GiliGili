use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use app_core::network::{Priority, ReadContext};
use async_channel::{Receiver, Sender};
use reqwest::{Client, ResponseBuilderExt, blocking::Request, redirect::Policy};
use tokio::task::{AbortHandle, JoinSet};

use super::{Cooldowns, HttpError, REQUEST_TIMEOUT, dns, retry_error, retry_status};

type Reply = Result<http::Response<Arc<[u8]>>, HttpError>;

#[derive(Clone)]
pub(super) struct Reads(Sender<Submission>);

struct Submission {
    query: Query,
    reader: Reader,
}

struct Reader {
    context: ReadContext,
    limit: u64,
    reply: mpsc::Sender<Reply>,
}

#[derive(PartialEq, Eq)]
pub(super) enum Generation {
    Asset(u64),
    Api(u64),
}

pub(super) struct Query {
    pub request: Request,
    pub redirect: bool,
    pub retries: u8,
    pub limit: u64,
    pub generation: Generation,
    pub allow_not_found: bool,
}

impl Query {
    fn matches(&self, other: &Self) -> bool {
        self.generation == other.generation
            && self.redirect == other.redirect
            && self.retries == other.retries
            && self.allow_not_found == other.allow_not_found
            && self.request.url() == other.request.url()
            && self.request.timeout() == other.request.timeout()
            && self.request.headers() == other.request.headers()
    }
}

struct Job {
    query: Query,
    readers: Vec<Reader>,
    running: Option<AbortHandle>,
    attempts: u8,
    ready: Instant,
}

impl Job {
    fn priority(&self) -> Option<Priority> {
        self.readers
            .iter()
            .filter(|reader| !reader.context.cancelled())
            .map(|reader| reader.context.priority)
            .max()
    }

    fn finish(self, result: Reply) {
        for reader in self.readers {
            let reply = if reader.context.cancelled() {
                Err(HttpError::Cancelled)
            } else if result
                .as_ref()
                .is_ok_and(|response| response.body().len() as u64 > reader.limit)
            {
                Err(HttpError::InvalidResponse)
            } else {
                result.clone()
            };
            let _ = reader.reply.send(reply);
        }
    }
}

impl Reads {
    pub(super) fn new(
        proxy: Option<reqwest::Proxy>,
        http2: bool,
        use_hickory: bool,
        cooldowns: Arc<Mutex<Cooldowns>>,
        retry_delay: Duration,
    ) -> Result<Self, String> {
        let build = |redirect| {
            let mut builder = super::client_builder(redirect, http2)
                .no_proxy()
                .dns_resolver(Arc::new(dns::BilibiliDns::new(use_hickory)));
            if let Some(proxy) = &proxy {
                builder = builder.proxy(proxy.clone());
            }
            builder.build().map_err(|_| "无法初始化网络客户端。".to_owned())
        };
        Self::start(build(Policy::none())?, build(Policy::limited(10))?, cooldowns, retry_delay)
    }

    fn start(
        direct: Client,
        redirect: Client,
        cooldowns: Arc<Mutex<Cooldowns>>,
        retry_delay: Duration,
    ) -> Result<Self, String> {
        let (send, recv) = async_channel::bounded(128);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "无法初始化请求调度。")?;
        std::thread::Builder::new()
            .name("http-reads".into())
            .spawn(move || {
                runtime.block_on(Queue::new(direct, redirect, cooldowns, retry_delay).run(recv));
            })
            .map_err(|_| "无法启动请求调度。")?;
        Ok(Self(send))
    }

    pub(super) fn get(&self, query: Query, context: ReadContext) -> Reply {
        if context.cancelled() {
            return Err(HttpError::Cancelled);
        }
        let (reply, receive) = mpsc::channel();
        let reader = Reader { context, limit: query.limit, reply };
        self.0
            .send_blocking(Submission { query, reader })
            .map_err(|_| HttpError::Transport)?;
        receive.recv().unwrap_or(Err(HttpError::Transport))
    }
}

struct Queue {
    direct: Client,
    redirect: Client,
    cooldowns: Arc<Mutex<Cooldowns>>,
    retry_delay: Duration,
    jobs: Vec<Job>,
    running: JoinSet<Attempt>,
    next_retry: Instant,
}

enum Attempt {
    Done(Reply),
    Retry(Duration),
}

const RETRY_SPACING: Duration = Duration::from_millis(100);
const CANCEL_INTERVAL: Duration = Duration::from_millis(40);

impl Queue {
    fn new(
        direct: Client,
        redirect: Client,
        cooldowns: Arc<Mutex<Cooldowns>>,
        retry_delay: Duration,
    ) -> Self {
        Self {
            direct,
            redirect,
            cooldowns,
            retry_delay,
            jobs: Vec::new(),
            running: JoinSet::new(),
            next_retry: Instant::now(),
        }
    }

    async fn run(mut self, recv: Receiver<Submission>) {
        loop {
            tokio::select! {
                item = recv.recv() => {
                    let Ok(item) = item else { break };
                    self.submit(item);
                    while let Ok(item) = recv.try_recv() {
                        self.submit(item);
                    }
                }
                Some(completed) = self.running.join_next_with_id(), if !self.running.is_empty() => {
                    let (id, attempt) = completed.unwrap_or_else(|error| {
                        (error.id(), Attempt::Done(Err(HttpError::Transport)))
                    });
                    self.complete(id, attempt);
                }
                _ = tokio::time::sleep(CANCEL_INTERVAL), if !self.jobs.is_empty() => {}
            }
            self.cancel_abandoned();
            self.dispatch();
        }
    }

    fn complete(&mut self, id: tokio::task::Id, attempt: Attempt) {
        let Some(index) = self
            .jobs
            .iter()
            .position(|job| job.running.as_ref().is_some_and(|task| task.id() == id))
        else {
            return;
        };
        let job = &mut self.jobs[index];
        job.running = None;
        match attempt {
            Attempt::Done(Err(HttpError::InvalidResponse))
                if job.readers.iter().any(|r| r.limit > job.query.limit) =>
            {
                job.query.limit = job.readers.iter().map(|r| r.limit).max().unwrap_or_default();
                job.attempts -= 1;
            }
            Attempt::Done(result) => self.jobs.remove(index).finish(result),
            Attempt::Retry(delay) => {
                let backoff = self.retry_delay * (1 << (job.attempts - 1).min(3));
                job.ready = Instant::now() + delay.max(backoff);
            }
        }
    }

    fn cancel_abandoned(&mut self) {
        self.jobs.retain_mut(|job| {
            job.readers.retain(|reader| {
                if reader.context.cancelled() {
                    let _ = reader.reply.send(Err(HttpError::Cancelled));
                    false
                } else {
                    true
                }
            });
            if !job.readers.is_empty() {
                return true;
            }
            if let Some(task) = &job.running {
                task.abort();
            }
            false
        });
    }

    fn submit(&mut self, item: Submission) {
        if let Some(job) = self.jobs.iter_mut().find(|job| job.query.matches(&item.query)) {
            if job.running.is_none() {
                job.query.limit = job.query.limit.max(item.query.limit);
            }
            job.readers.push(item.reader);
        } else {
            self.jobs.push(Job {
                query: item.query,
                readers: vec![item.reader],
                running: None,
                attempts: 0,
                ready: Instant::now(),
            });
        }
    }

    fn next(&self, now: Instant, active: usize) -> Option<usize> {
        self.jobs
            .iter()
            .enumerate()
            .filter_map(|(index, job)| {
                if job.running.is_some()
                    || now < job.ready
                    || (job.attempts > 0 && now < self.next_retry)
                {
                    return None;
                }
                let priority = job.priority()?;
                (active < priority.concurrency()).then_some((priority, std::cmp::Reverse(index)))
            })
            .max()
            .map(|(_, index)| index.0)
    }

    fn dispatch(&mut self) {
        while let Some(index) = self.next(Instant::now(), self.running.len()) {
            let job = &mut self.jobs[index];
            if let Err(error) = super::check_cooldown(&self.cooldowns, job.query.request.url()) {
                self.jobs.remove(index).finish(Err(error));
                continue;
            }
            if job.attempts > 0 {
                self.next_retry = Instant::now() + RETRY_SPACING;
            }
            let client = if job.query.redirect {
                &self.redirect
            } else {
                &self.direct
            };
            let query = &job.query;
            let request = client
                .get(query.request.url().clone())
                .headers(query.request.headers().clone())
                .timeout(query.request.timeout().copied().unwrap_or(REQUEST_TIMEOUT));
            job.running = Some(self.running.spawn(fetch(
                request,
                query.request.url().clone(),
                query.limit,
                job.attempts < query.retries,
                query.allow_not_found,
                self.cooldowns.clone(),
            )));
            job.attempts += 1;
        }
    }
}

async fn fetch(
    request: reqwest::RequestBuilder,
    url: url::Url,
    limit: u64,
    retry: bool,
    allow_not_found: bool,
    cooldowns: Arc<Mutex<Cooldowns>>,
) -> Attempt {
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) if retry && retry_error(&url, &error) => return Attempt::Retry(Duration::ZERO),
        Err(error) => return Attempt::Done(Err(error.into())),
    };
    if retry
        && let Some(delay) = retry_status(&url, response.url(), response.status(), response.headers())
    {
        return Attempt::Retry(delay);
    }
    if !(allow_not_found && response.status() == reqwest::StatusCode::NOT_FOUND)
        && let Err(error) = super::check_response_status(
            &cooldowns,
            response.url(),
            response.status(),
            response.headers(),
        )
    {
        return Attempt::Done(Err(error));
    }
    Attempt::Done(buffer(response, limit, allow_not_found).await)
}

async fn buffer(mut response: reqwest::Response, limit: u64, allow_not_found: bool) -> Reply {
    let status = response.status();
    let mut body = Vec::new();
    if status.is_success() || (allow_not_found && status == reqwest::StatusCode::NOT_FOUND) {
        if response.content_length().is_some_and(|size| size > limit) {
            return Err(HttpError::InvalidResponse);
        }
        while let Some(chunk) = response.chunk().await? {
            if (body.len() + chunk.len()) as u64 > limit {
                return Err(HttpError::InvalidResponse);
            }
            body.extend_from_slice(&chunk);
        }
    }
    let mut reply = http::Response::builder()
        .url(response.url().clone())
        .status(status)
        .version(response.version())
        .body(Arc::from(body))
        .map_err(|_| HttpError::InvalidResponse)?;
    *reply.headers_mut() = std::mem::take(response.headers_mut());
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::network::ReadScope;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
    };

    fn queue() -> Queue {
        let client = Client::builder().no_proxy().build().unwrap();
        Queue::new(client.clone(), client, Arc::default(), Duration::ZERO)
    }

    fn submission(url: &str, priority: Priority) -> (Submission, mpsc::Receiver<Reply>) {
        let (reply, receive) = mpsc::channel();
        let mut context = ReadContext::default();
        context.priority = priority;
        let query = Query {
            request: Request::new(reqwest::Method::GET, url.parse().unwrap()),
            redirect: false,
            retries: 1,
            limit: 16,
            generation: Generation::Api(0),
            allow_not_found: false,
        };
        (
            Submission {
                query,
                reader: Reader { context, reply, limit: 16 },
            },
            receive,
        )
    }

    #[test]
    fn higher_priority_subscribers_promote_only_matching_requests() {
        let mut queue = queue();
        let url = "https://api.bilibili.com/x/a";
        let scope = ReadScope::default();
        queue.submit(submission(url, Priority::Background).0);
        queue.submit(submission("https://api.bilibili.com/x/b", Priority::Interactive).0);
        let mut first = submission(url, Priority::Playback).0;
        first.reader.context = scope.context(Priority::Playback);
        queue.submit(first);
        assert_eq!(queue.jobs.len(), 2);
        assert_eq!(queue.next(Instant::now(), 10), Some(0));
        drop(scope);
        queue.cancel_abandoned();
        assert_eq!(queue.next(Instant::now(), 10), None);
        assert_eq!(queue.next(Instant::now(), 6), Some(1));

        let mut other = submission(url, Priority::Interactive).0;
        other.query.generation = Generation::Api(1);
        queue.submit(other);
        let mut other = submission(url, Priority::Interactive).0;
        other
            .query
            .request
            .headers_mut()
            .insert(reqwest::header::COOKIE, "user=1".parse().unwrap());
        queue.submit(other);
        let mut other = submission(url, Priority::Interactive).0;
        other.query.redirect = true;
        queue.submit(other);
        assert_eq!(queue.jobs.len(), 5);
    }

    #[test]
    fn simultaneous_readers_share_bytes_but_keep_individual_limits_and_cancellation() {
        let mut queue = queue();
        let scope = ReadScope::default();
        let mut consumers = Vec::new();
        for i in 0..8 {
            let (mut item, receive) = submission("https://example.org/a", Priority::Cover);
            if i == 0 {
                item.reader.context = scope.context(Priority::Cover);
            } else if i == 1 {
                item.query.limit = 1;
                item.reader.limit = 1;
            }
            queue.submit(item);
            consumers.push(receive);
        }
        assert_eq!(queue.jobs.len(), 1);
        drop(scope);
        queue.cancel_abandoned();
        let bytes: Arc<[u8]> = Arc::from([1, 2]);
        queue.jobs.pop().unwrap().finish(Ok(http::Response::new(bytes.clone())));
        for (i, receive) in consumers.into_iter().enumerate() {
            let result = receive.try_recv().unwrap();
            match i {
                0 => assert!(matches!(result, Err(HttpError::Cancelled))),
                1 => assert!(matches!(result, Err(HttpError::InvalidResponse))),
                _ => assert!(Arc::ptr_eq(result.unwrap().body(), &bytes)),
            }
        }
        assert!(queue.jobs.is_empty());
    }

    #[test]
    fn retry_spacing_does_not_delay_new_playback() {
        let mut queue = queue();
        queue.submit(submission("https://example.org/a", Priority::Cover).0);
        queue.submit(submission("https://example.org/b", Priority::Cover).0);
        for job in &mut queue.jobs {
            job.attempts = 1;
        }
        let now = Instant::now();
        queue.next_retry = now + RETRY_SPACING;
        assert_eq!(queue.next(now, 0), None);
        assert_eq!(queue.next(queue.next_retry, 0), Some(0));
        queue.submit(submission("https://example.org/play", Priority::Playback).0);
        assert_eq!(queue.next(Instant::now(), 0), Some(2));
    }

    #[test]
    fn leaving_the_last_page_interrupts_an_unfinished_http_body() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/pending", listener.local_addr().unwrap());
        let client = Client::builder().no_proxy().build().unwrap();
        let reads = Reads::start(client.clone(), client, Arc::default(), Duration::ZERO).unwrap();
        let scope = ReadScope::default();
        let (mut item, receive) = submission(&url, Priority::Interactive);
        item.reader.context = scope.context(Priority::Interactive);
        reads.0.send_blocking(item).unwrap();
        let (mut socket, _) = listener.accept().unwrap();
        let timeout = Duration::from_secs(4);
        socket.set_read_timeout(Some(timeout)).unwrap();
        let mut input = BufReader::new(&socket);
        let mut line = String::new();
        while !line.ends_with("\r\n\r\n") {
            assert_ne!(input.read_line(&mut line).unwrap(), 0);
        }
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n1")
            .unwrap();
        drop(scope);
        assert!(matches!(receive.recv_timeout(timeout).unwrap(), Err(HttpError::Cancelled)));
        let mut byte = [0];
        match socket.read(&mut byte) {
            Ok(count) => assert_eq!(count, 0),
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset),
        }
    }
}
