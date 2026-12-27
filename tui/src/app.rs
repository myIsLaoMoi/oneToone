use crate::{config::*, input::*};
use client_common::{
    normalize,
    transfer::{
        Destination, FolderError, Grant, Item, Job, Progress, Request, inspect, try_prepare_folder,
    },
};
use crossterm::event::{Event, KeyCode as K, KeyEvent, KeyEventKind, KeyModifiers as Mods};
use std::{
    env,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Send,
    Receive,
    History,
    Settings,
}
pub const PAGES: [Page; 4] = [Page::Send, Page::Receive, Page::History, Page::Settings];

pub enum Overlay {
    Edit(Editor),
    Browse(Browser),
    Confirm { exit: bool },
    Help,
}

pub struct Task {
    pub job: Arc<Job>,
    pub progress: Progress,
    pub index: usize,
    pub stopping: bool,
}

pub struct Record {
    pub time: String,
    pub sending: bool,
    pub progress: Progress,
    pub share: Option<String>,
}

pub struct App {
    pub settings: Settings,
    grant: Option<Grant>,
    saved: Settings,
    pub config: PathBuf,
    pub page: Page,
    pub overlay: Option<Overlay>,
    pub items: Vec<Item>,
    pub index: usize,
    pub relay: bool,
    pub code: String,
    pub history: Vec<Record>,
    pub task: Option<Task>,
    pub notice: String,
    pub exit: bool,
    exiting: bool,
    clipboard: Option<arboard::Clipboard>,
    probe: Option<mpsc::Receiver<Result<(), String>>>,
}

impl App {
    pub fn new(mut args: Args, config: PathBuf) -> Result<Self, String> {
        // An existing file takes precedence over a six-digit pickup code.
        if !args.relay
            && args.receive.is_none()
            && let [path] = args.files.as_slice()
            && let Some(value) = path.to_str()
            && (value.len() == 6 || value.starts_with("https://") || value.starts_with("http://"))
            && let Ok(code) = ticket(value)
            && !path.exists()
        {
            args.receive = Some(code);
            args.files.clear();
        }
        let saved =
            Settings::load(&config).map_err(|e| format!("无法读取 {}（{e}）", config.display()))?;
        let mut settings = saved.clone();
        if let Some(base) = args.server {
            settings.base = normalize(&base)?;
        }
        if let Some(dir) = args.output {
            settings.folder = absolute(&dir)?;
        }
        let mut app = Self {
            settings,
            grant: None,
            saved,
            config,
            page: if args.receive.is_some() {
                Page::Receive
            } else {
                Page::Send
            },
            overlay: None,
            items: vec![],
            index: 0,
            relay: args.relay,
            code: args
                .receive
                .as_deref()
                .map(ticket)
                .transpose()?
                .unwrap_or_default(),
            history: vec![],
            task: None,
            notice: String::new(),
            exit: false,
            exiting: false,
            clipboard: None,
            probe: None,
        };
        app.add(
            args.files
                .into_iter()
                .map(|p| absolute(&p))
                .collect::<Result<_, _>>()?,
        )?;
        Ok(app)
    }

    fn add(&mut self, paths: Vec<PathBuf>) -> Result<(), String> {
        for item in inspect(paths)? {
            if let Some(i) = self.items.iter().position(|it| it.path == item.path) {
                self.index = i;
                self.items[i] = item;
            } else {
                self.index = self.items.len();
                self.items.push(item);
            }
        }
        Ok(())
    }

    fn destination(&self, folder: &Path) -> Result<Destination, FolderError> {
        let grant = if folder == self.settings.folder {
            self.grant.as_ref()
        } else {
            None
        };
        try_prepare_folder(folder, self.config.parent().unwrap(), grant)
    }

    fn set_folder(&mut self, folder: PathBuf) -> Result<(), String> {
        let dest = match self.destination(&folder) {
            Ok(dest) => dest,
            #[cfg(windows)]
            Err(FolderError::NeedsPicker(_)) => return self.pick_folder(true),
            Err(e) => return Err(e.message()),
        };
        self.save_folder(folder, dest.grant)
    }

    fn save_folder(&mut self, folder: PathBuf, grant: Option<Grant>) -> Result<(), String> {
        let mut next = self.saved.clone();
        next.folder = folder.clone();
        next.save(&self.config)?;
        self.saved = next;
        self.settings.folder = folder;
        self.grant = grant;
        self.notice = "已保存接收目录".into();
        #[cfg(windows)]
        if let Some(grant) = self.grant.as_ref()
            && client_common::folders::remember(grant).is_err()
        {
            self.notice = "已保存目录，Windows 可能在下次启动时要求重新选择。".into();
        }
        Ok(())
    }

    #[cfg(windows)]
    fn pick_folder(&mut self, persist: bool) -> Result<(), String> {
        use client_common::folders;
        let Some((folder, grant)) = folders::pick_console()? else {
            return Err("已取消选择，原目录和取件码未更改".into());
        };
        let dest = try_prepare_folder(&folder, self.config.parent().unwrap(), Some(&grant))
            .map_err(|e| match e {
                FolderError::NeedsPicker(_) => format!(
                    "Windows 仍不允许写入「{}」，请检查目录权限或选择其他位置",
                    folder.display()
                ),
                other => other.message(),
            })?;
        let access = dest.grant.or(Some(grant));
        if persist {
            self.save_folder(folder, access)?;
        } else {
            // A command-line destination must not replace the saved preference.
            self.settings.folder = folder;
            self.grant = access;
            self.notice = "已选择本次保存目录，请确认位置后按 Enter 接收".into();
        }
        self.overlay = None;
        Ok(())
    }

    fn edit(&mut self, field: Field) {
        let text = match field {
            Field::Folder => self.settings.folder.display().to_string(),
            Field::Server => self.settings.base.clone(),
            Field::File | Field::Code => String::new(),
        };
        self.overlay = Some(Overlay::Edit(Editor::new(field, text)));
    }

    fn submit(&mut self, field: Field, value: &str) -> Result<(), String> {
        match field {
            Field::File => self.add(vec![input_path(value)?])?,
            Field::Folder => self.set_folder(input_path(value)?)?,
            Field::Code => self.code = ticket(value)?,
            Field::Server => {
                let base = normalize(value)?;
                let mut next = self.saved.clone();
                next.base = base.clone();
                next.save(&self.config)?;
                self.saved = next;
                self.settings.base = base;
                self.probe = None;
                self.notice = "已保存服务器地址".into();
            }
        }
        self.overlay = None;
        Ok(())
    }

    fn probe_server(&mut self) {
        if self.probe.is_some() {
            return;
        }
        let base = self.settings.base.clone();
        let (tx, rx) = mpsc::channel();
        self.probe = Some(rx);
        self.notice = "正在测试连接…".into();
        thread::spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())
                .and_then(|rt| rt.block_on(client_common::test_server(base)));
            let _ = tx.send(result);
        });
    }

    fn start(&mut self) -> Result<(), String> {
        let base = normalize(&self.settings.base)?;
        let request = if self.page == Page::Send {
            if self.items.is_empty() {
                self.browse(false)?;
                return Ok(());
            }
            let items = inspect(self.items.iter().map(|it| it.path.clone()).collect())?;
            Request::Send {
                items,
                relay: self.relay,
            }
        } else {
            let code = ticket(&self.code)?;
            let stage = match self.destination(&self.settings.folder) {
                Ok(stage) => stage,
                #[cfg(windows)]
                Err(FolderError::NeedsPicker(_)) => return self.pick_folder(false),
                Err(e) => return Err(e.message()),
            };
            Request::Receive { code, stage }
        };
        let job = Arc::new(Job::new());
        let progress = job.progress();
        let worker = job.clone();
        thread::Builder::new()
            .spawn(move || worker.run(base, request))
            .map_err(|e| e.to_string())?;
        self.task = Some(Task {
            progress,
            job,
            index: 0,
            stopping: false,
        });
        self.probe = None;
        Ok(())
    }

    pub fn refreshing(&self) -> bool {
        self.probe.is_some() || self.task.as_ref().is_some_and(|t| !t.progress.done)
    }

    pub fn tick(&mut self) {
        if let Some(rx) = &self.probe {
            match rx.try_recv() {
                Ok(result) => {
                    self.notice = result.map_or_else(|e| e, |_| "已连接文件快传服务".into());
                    self.probe = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.notice = "连接测试异常结束".into();
                    self.probe = None;
                }
                _ => {}
            }
        }
        let Some(task) = &mut self.task else { return };
        if task.progress.done {
            return;
        }
        task.progress = task.job.progress();
        if task.progress.done {
            self.overlay = None;
            self.exit = self.exiting;
            self.notice.clear();
            let now = time::OffsetDateTime::now_local()
                .unwrap_or_else(|_| time::OffsetDateTime::now_utc());
            let progress = task.job.progress();
            let share = self.share();
            self.history.insert(
                0,
                Record {
                    time: format!("{:02}:{:02}", now.hour(), now.minute()),
                    sending: self.page == Page::Send,
                    progress,
                    share,
                },
            );
            self.history.truncate(30);
        }
    }

    pub fn share(&self) -> Option<String> {
        let p = &self.task.as_ref()?.progress;
        (self.page == Page::Send && !p.code.is_empty() && !p.failed && (!p.done || p.relayed))
            .then(|| format!("{}/#/receive?c={}", self.settings.base, p.code))
    }

    fn copy(&mut self, text: String) -> Result<(), String> {
        let error = "剪贴板不可用，请手动复制屏幕上的内容";
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new().map_err(|_| error)?);
        }
        self.clipboard
            .as_mut()
            .unwrap()
            .set_text(text)
            .map_err(|_| error)?;
        self.notice = "已复制到剪贴板".into();
        Ok(())
    }

    fn open_folder(&self) -> Result<(), String> {
        #[cfg(windows)]
        {
            client_common::folders::open(&self.settings.folder, self.grant.as_ref())
        }
        #[cfg(not(windows))]
        {
            use std::process::{Command, Stdio};
            let opener = if cfg!(target_os = "macos") {
                "open"
            } else {
                "xdg-open"
            };
            let mut child = Command::new(opener)
                .arg(&self.settings.folder)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("无法打开目录：{e}"))?;
            thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
    }

    fn task_key(&mut self, key: K) -> Result<(), String> {
        let task = self.task.as_mut().unwrap();
        if scroll(&mut task.index, task.progress.names.len(), key) {
            return Ok(());
        }
        match key {
            K::Esc | K::Enter if task.progress.done => {
                if !task.progress.failed {
                    if self.page == Page::Send {
                        self.items.clear();
                        self.index = 0;
                    } else {
                        self.code.clear();
                    }
                }
                self.task = None;
            }
            K::Char('q') if task.progress.done => self.exit = true,
            K::Esc | K::Char('q' | 'x') if !task.progress.done => {
                self.overlay = Some(Overlay::Confirm {
                    exit: key == K::Char('q'),
                });
            }
            K::Char('c' | 'l') if self.page == Page::Send => {
                let code = task.progress.code.clone();
                let url = self.share().ok_or("当前没有可分享的取件码")?;
                self.copy(if key == K::Char('l') { url } else { code })?;
            }
            K::Char('c') if self.page == Page::Receive => {
                self.copy(self.settings.folder.display().to_string())?
            }
            K::Char('o') if self.page == Page::Receive => self.open_folder()?,
            K::Char('e') => {
                let msg = task.progress.message.clone();
                self.copy(msg)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn browse(&mut self, folder: bool) -> Result<(), String> {
        let start = if folder && self.settings.folder.is_dir() {
            self.settings.folder.clone()
        } else if !folder
            && let Some(parent) = self.items.get(self.index).and_then(|it| it.path.parent())
        {
            parent.to_owned()
        } else {
            env::current_dir().map_err(|e| e.to_string())?
        };
        self.overlay = Some(Overlay::Browse(Browser::open(&start, folder)?));
        Ok(())
    }

    fn browser_key(&mut self, key: K) -> Result<(), String> {
        let Some(Overlay::Browse(b)) = &mut self.overlay else {
            return Ok(());
        };
        if key == K::Tab {
            self.overlay = None;
            return Ok(());
        }
        if key == K::Char('/') {
            b.search(Some(String::new()));
            return Ok(());
        }
        if let K::Char(c) = key
            && c != ' '
            && (b.filter.is_some() || !matches!(c, 'j' | 'k'))
        {
            let mut query = b.filter.take().unwrap_or_default();
            query.push(c);
            b.search(Some(query));
            return Ok(());
        }
        if key == K::Backspace
            && let Some(mut query) = b.filter.take()
        {
            query.pop();
            b.search((!query.is_empty()).then_some(query));
            return Ok(());
        }
        if scroll(&mut b.index, b.visible.len(), key) {
            return Ok(());
        }
        match key {
            K::Backspace | K::Left => {
                if let Some(parent) = b.folder.clone().parent() {
                    b.navigate(parent)?;
                }
            }
            K::Char(' ') if b.picking_folder => {
                let path = b.folder.clone();
                self.set_folder(path)?;
                self.overlay = None;
            }
            K::Enter | K::Right | K::Char(' ') => {
                let Some(entry) = b.entry(b.index) else {
                    return Ok(());
                };
                let path = entry.path.clone();
                if entry.dir {
                    b.navigate(&path)?;
                } else if key != K::Right {
                    if key == K::Char(' ')
                        && let Some(i) = self.items.iter().position(|it| it.path == path)
                    {
                        self.items.remove(i);
                        self.index = self.index.min(self.items.len().saturating_sub(1));
                    } else {
                        self.add(vec![path])?;
                    }
                    if key == K::Enter {
                        self.overlay = None;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn paste(&mut self, text: &str) -> Result<(), String> {
        match &mut self.overlay {
            Some(Overlay::Edit(editor)) => {
                if text.trim().lines().count() > 1 {
                    return Err("请一次输入一项".into());
                }
                editor.insert(text.trim());
            }
            Some(Overlay::Browse(b)) => b.search(Some(text.trim().to_owned())),
            None if self.task.is_none() && matches!(self.page, Page::Send | Page::Receive) => {
                let text = text.trim();
                match ticket(text) {
                    Ok(code) => {
                        self.code = code;
                        self.page = Page::Receive;
                        self.index = 0;
                    }
                    Err(error)
                        if self.page == Page::Receive
                            || text.starts_with("http://")
                            || text.starts_with("https://") =>
                    {
                        return Err(error);
                    }
                    Err(_) => {
                        let paths = text
                            .lines()
                            .filter(|s| !s.trim().is_empty())
                            .map(input_path)
                            .collect::<Result<_, _>>()?;
                        self.add(paths)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn handle(&mut self, event: Event) {
        let result = match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                self.notice.clear();
                self.key(key)
            }
            Event::Paste(s) => {
                self.notice.clear();
                self.paste(&s)
            }
            _ => return,
        };
        if let Err(e) = result {
            self.notice = e;
        }
    }

    fn key(&mut self, key: KeyEvent) -> Result<(), String> {
        let ctrl = key.modifiers.contains(Mods::CONTROL);
        let k = if self.overlay.is_none()
            && let K::Char(c) = key.code
        {
            K::Char(c.to_ascii_lowercase())
        } else {
            key.code
        };
        if k == K::Char('v')
            && (ctrl
                || (self.overlay.is_none()
                    && self.task.is_none()
                    && matches!(self.page, Page::Send | Page::Receive)))
        {
            let text = arboard::Clipboard::new()
                .and_then(|mut c| c.get_text())
                .map_err(|_| "剪贴板不可用，请在输入框中粘贴")?;
            return self.paste(&text);
        }
        if ctrl && k == K::Char('c') {
            if self.task.as_ref().is_some_and(|t| !t.progress.done) {
                self.overlay = Some(Overlay::Confirm { exit: true });
            } else {
                self.exit = true;
            }
            return Ok(());
        }
        if self.overlay.is_some() && k == K::Esc {
            if let Some(Overlay::Browse(b)) = &mut self.overlay
                && b.filter.is_some()
            {
                b.search(None);
                return Ok(());
            }
            self.overlay = None;
            return Ok(());
        }
        match &mut self.overlay {
            Some(Overlay::Edit(edit)) => {
                if k == K::Enter {
                    let (field, text) = (edit.field, edit.text.clone());
                    self.submit(field, &text)?;
                } else {
                    edit.key(key);
                }
                return Ok(());
            }
            Some(Overlay::Browse(_)) => return self.browser_key(k),
            Some(Overlay::Help) => {
                self.overlay = None;
                return Ok(());
            }
            Some(Overlay::Confirm { exit }) => {
                if matches!(k, K::Char('y' | 'Y')) {
                    self.exiting = *exit;
                    let task = self.task.as_mut().unwrap();
                    task.stopping = true;
                    task.job.cancel();
                }
                self.overlay = None;
                return Ok(());
            }
            None => {}
        }
        if k == K::Char('?') {
            self.overlay = Some(Overlay::Help);
            return Ok(());
        }
        if self.task.is_some() {
            return self.task_key(k);
        }
        let page = self.page as usize;
        let next = match k {
            K::Esc => Some(0),
            K::Tab | K::Right => Some((page + 1) % 4),
            K::BackTab | K::Left => Some((page + 3) % 4),
            K::F(n @ 1..=4) => Some(usize::from(n - 1)),
            K::Char('q') => {
                self.exit = true;
                return Ok(());
            }
            K::Char('s') => {
                self.edit(Field::Server);
                return Ok(());
            }
            K::Char('t') => {
                self.probe_server();
                return Ok(());
            }
            K::Char('o') if ctrl => {
                self.page = Page::Send;
                self.index = 0;
                return self.browse(false);
            }
            _ => None,
        };
        if let Some(i) = next {
            self.page = PAGES[i];
            self.index = 0;
            return Ok(());
        }
        // Windows consoles can deliver a pasted URL as individual keys.
        if matches!(self.page, Page::Send | Page::Receive) && matches!(k, K::Char('i' | 'h')) {
            self.page = Page::Receive;
            self.index = 0;
            let prefix = if k == K::Char('h') { "h" } else { "" };
            self.overlay = Some(Overlay::Edit(Editor::new(Field::Code, prefix.into())));
            return Ok(());
        }
        match self.page {
            Page::Send => {
                if scroll(&mut self.index, self.items.len(), k) {
                    return Ok(());
                }
                match k {
                    K::Char(c @ '0'..='9') => {
                        self.page = Page::Receive;
                        self.index = 0;
                        self.code = c.to_string();
                    }
                    K::Char('b') => self.browse(false)?,
                    K::Char('a') => self.edit(Field::File),
                    K::Char('m' | ' ') => self.relay = !self.relay,
                    K::Char('x') => {
                        self.items.clear();
                        self.index = 0;
                    }
                    K::Delete | K::Backspace if !self.items.is_empty() => {
                        self.items.remove(self.index);
                        self.index = self.index.min(self.items.len().saturating_sub(1));
                    }
                    K::Enter => self.start()?,
                    _ => {}
                }
            }
            Page::Receive | Page::Settings => match k {
                #[cfg(windows)]
                K::Char('w') => self.pick_folder(true)?,
                K::Char('d') => self.edit(Field::Folder),
                K::Char('b') => self.browse(true)?,
                K::Char('o') => self.open_folder()?,
                K::Char('c') => self.copy(self.settings.folder.display().to_string())?,
                K::Enter if self.page == Page::Settings => self.edit(Field::Server),
                _ if self.page == Page::Settings => {}
                K::Char(n @ '0'..='9') if self.code.len() < 6 => self.code.push(n),
                K::Enter if self.code.is_empty() => self.edit(Field::Code),
                K::Backspace => {
                    self.code.pop();
                }
                K::Char('x') | K::Delete => self.code.clear(),
                K::Enter => self.start()?,
                _ => {}
            },
            Page::History => {
                if matches!(k, K::Char('c' | 'l')) {
                    let record = self.history.get(self.index).ok_or("暂无传输记录")?;
                    let link = record
                        .share
                        .as_ref()
                        .ok_or("只有上传成功的中转任务可再次分享")?;
                    self.copy(if k == K::Char('c') {
                        record.progress.code.clone()
                    } else {
                        link.clone()
                    })?;
                } else if k == K::Char('x') {
                    self.history.clear();
                    self.index = 0;
                } else {
                    scroll(&mut self.index, self.history.len(), k);
                }
            }
        }
        Ok(())
    }
}
