use crate::{
    app::*,
    input::{Browser, Editor, Field},
};
use ratatui::{
    prelude::*,
    widgets::{Block, BorderType, Clear, Paragraph, Wrap},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const BG: Color = Color::Rgb(13, 18, 30);
const PANEL: Color = Color::Rgb(21, 30, 47);
const RAISED: Color = Color::Rgb(34, 48, 70);
const FOCUS: Color = Color::Rgb(26, 62, 73);
const BORDER: Color = Color::Rgb(65, 83, 111);
const INK: Color = Color::Rgb(235, 241, 252);
const MUTED: Color = Color::Rgb(156, 175, 202);
const MINT: Color = Color::Rgb(87, 228, 192);
const BLUE: Color = Color::Rgb(156, 175, 255);
const GOLD: Color = Color::Rgb(255, 203, 128);
const RED: Color = Color::Rgb(255, 142, 151);

fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
                '�'
            } else {
                c
            }
        })
        .collect()
}

fn size(n: u64) -> String {
    let units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = n as f64;
    let mut i = 0;
    while value >= 1024. && i < units.len() - 1 {
        value /= 1024.;
        i += 1
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{value:.1} {}", units[i])
    }
}

fn row(area: Rect, n: u16) -> Rect {
    Rect::new(area.x, area.y + n, area.width, u16::from(n < area.height))
}

fn line(f: &mut Frame, area: Rect, n: u16, text: impl AsRef<str>, color: Color) {
    f.render_widget(Line::raw(clean(text.as_ref())).fg(color), row(area, n))
}

fn center<'a>(f: &mut Frame, area: Rect, n: u16, content: impl Into<Line<'a>>) {
    f.render_widget(content.into().centered(), row(area, n))
}

fn wrapped(f: &mut Frame, area: Rect, n: u16, text: &str, color: Color) {
    if n >= area.height {
        return;
    }
    let mut target = row(area, n);
    target.height = (area.height - n).min(2);
    f.render_widget(
        Paragraph::new(clean(text))
            .fg(color)
            .wrap(Wrap { trim: false }),
        target,
    );
}

fn panel(f: &mut Frame, area: Rect, title: &str, meta: &str, accent: Color) -> Rect {
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(BORDER)
        .bg(PANEL);
    if !title.is_empty() {
        block = block.title(format!(" {title} ").fg(accent).bold());
    }
    if !meta.is_empty() {
        block = block.title(Line::raw(format!(" {meta} ")).right_aligned().fg(MUTED));
    }
    let inner = block.inner(area).inner(Margin::new(1, 0));
    f.render_widget(block, area);
    inner
}

fn key(label: &str, color: Color) -> Span<'static> {
    format!(" {label} ").bold().bg(color).fg(BG)
}

// Keep a shortcut and its caption together when the terminal narrows.
fn actions(f: &mut Frame, area: Rect, items: &[(&str, &str)]) {
    let mut result = Line::default();
    for (i, &(shortcut, label)) in items.iter().enumerate() {
        let spacing = if i == 0 {
            ""
        } else if area.width < 68 {
            "  "
        } else {
            "    "
        };
        let need = spacing.len() + shortcut.width() + label.width() + 3;
        if result.width() + need > area.width as usize {
            break;
        }
        result.push_span(spacing);
        result.push_span(if i == 0 {
            key(shortcut, MINT)
        } else {
            format!(" {shortcut} ").fg(INK).bg(RAISED).bold()
        });
        result.push_span(format!(" {label}").fg(if i == 0 { INK } else { MUTED }));
    }
    f.render_widget(result, area);
}

fn header(f: &mut Frame, area: Rect, app: &App) {
    let wide = area.width >= 72;
    let [brand, server] = Layout::horizontal([
        Constraint::Length(if wide { 30 } else { 14 }),
        Constraint::Fill(1),
    ])
    .areas(row(area, 0));
    let mut name = Line::from(vec!["▞▞ ".fg(MINT), "文件快传".fg(INK).bold()]);
    if wide {
        name.push_span("  ONE TO ONE".fg(MUTED));
    }
    f.render_widget(name, brand);
    let addr = &app.settings.base;
    let insecure = addr.starts_with("http://");
    let tag = if insecure {
        key("HTTP 明文", GOLD)
    } else {
        key("HTTPS", MINT)
    };
    let host = addr
        .split_once("://")
        .map_or(addr.as_str(), |(_, rest)| rest);
    let limit = usize::from(server.width).saturating_sub(tag.width() + 2);
    let server_name = if host.width() > limit {
        format!(
            "{}…",
            host.chars()
                .take(limit.saturating_sub(1))
                .collect::<String>()
        )
    } else {
        host.to_owned()
    };
    f.render_widget(
        Line::from(vec![server_name.fg(MUTED), "  ".into(), tag]).right_aligned(),
        server,
    );

    let nav = row(area, 2);
    let show_global = app.task.is_none() && app.overlay.is_none();
    let mut tabs = Line::default();
    for (i, label) in ["发送", "接收", "记录", "设置"].iter().enumerate() {
        let active = app.page == PAGES[i];
        let title = format!(" F{} {label} ", i + 1);
        tabs.push_span(if active {
            title.fg(BG).bg(if i == 1 { BLUE } else { MINT }).bold()
        } else {
            title.fg(MUTED)
        });
        tabs.push_span(if wide { "   " } else { " " });
    }
    if show_global && nav.width as usize >= tabs.width() + 18 {
        f.render_widget(Line::raw("? 帮助    Q 退出").right_aligned().fg(MUTED), nav);
    }
    f.render_widget(tabs, nav);
}

fn home(f: &mut Frame, area: Rect) {
    let [left, _, right] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(if area.width < 66 { 1 } else { 2 }),
        Constraint::Fill(1),
    ])
    .areas(area);
    let up = [
        "     ▄▄     ",
        "   ▄████▄   ",
        "  ▀▀ ██ ▀▀  ",
        "     ██     ",
        " ▀▄▄▄▄▄▄▄▄▀ ",
    ];
    let down = [
        "     ██     ",
        "  ▄▄ ██ ▄▄  ",
        "   ▀████▀   ",
        "     ▀▀     ",
        " ▀▄▄▄▄▄▄▄▄▀ ",
    ];
    for (rect, color, title, art, shortcut, primary, alt) in [
        (
            left,
            MINT,
            "发送文件",
            up,
            "Enter",
            "选择文件",
            "A  输入路径",
        ),
        (
            right,
            BLUE,
            "接收文件",
            down,
            "0–9",
            "输入取件码",
            "V  粘贴链接",
        ),
    ] {
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .bg(PANEL)
            .border_style(if color == MINT {
                Color::Rgb(44, 124, 119)
            } else {
                Color::Rgb(75, 89, 153)
            });
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        let tall = inner.height >= 10;
        let height = if tall { inner.height.min(11) } else { 5 };
        let mut y = inner.height.saturating_sub(height) / 2;
        if tall {
            for (j, s) in art.into_iter().enumerate() {
                center(
                    f,
                    inner,
                    y + j as u16,
                    s.fg(if j == 4 { MUTED } else { color }),
                );
            }
            y += height - 5;
        }
        center(f, inner, y, title.fg(INK).bold());
        center(
            f,
            inner,
            y + 2,
            Line::from(vec![key(shortcut, color), format!(" {primary}").fg(INK)]),
        );
        center(f, inner, y + 4, alt.fg(MUTED));
    }
}

fn mode(f: &mut Frame, area: Rect, app: &App) {
    let (title, note, color) = if app.relay {
        ("服务器中转", "对方可稍后下载", BLUE)
    } else {
        ("直连优先", "直连失败时自动中转", MINT)
    };
    f.render_widget(
        Line::from(vec![
            " M ".fg(INK).bg(RAISED).bold(),
            format!(" 切换模式  ·  {title}").fg(color).bold(),
            format!("   {note}").fg(MUTED),
        ]),
        area,
    );
}

fn list(
    f: &mut Frame,
    area: Rect,
    len: usize,
    index: usize,
    item: impl Fn(usize) -> (String, String, Color),
) {
    let height = area.height as usize;
    let start = index
        .saturating_sub(height / 2)
        .min(len.saturating_sub(height));
    for (n, i) in (start..len).take(height).enumerate() {
        let (name, meta, accent) = item(i);
        let area = row(area, n as u16);
        let selected = index == i;
        if selected {
            f.render_widget(Block::new().bg(FOCUS), area);
        }
        let [left, right] = Layout::horizontal([
            Constraint::Fill(1),
            Constraint::Length(meta.width() as u16 + 1),
        ])
        .areas(area);
        let prefix = if selected { "▌ " } else { "  " };
        line(
            f,
            left,
            0,
            format!("{prefix}{name}"),
            if selected { MINT } else { INK },
        );
        f.render_widget(Line::raw(clean(&meta)).right_aligned().fg(accent), right);
    }
}

fn send(f: &mut Frame, area: Rect, app: &App) {
    let [main, _, settings] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);
    mode(f, settings, app);
    if app.items.is_empty() {
        home(f, main);
        return;
    }
    let total = app
        .items
        .iter()
        .fold(0u64, |n, it| n.saturating_add(it.size));
    let body = panel(
        f,
        main,
        "待发送",
        &format!("{} 个文件  ·  {}", app.items.len(), size(total)),
        MINT,
    );
    let [files, path] = Layout::vertical([Constraint::Fill(1), Constraint::Length(2)]).areas(body);
    list(f, files, app.items.len(), app.index, |i| {
        let it = &app.items[i];
        (it.name.clone(), size(it.size), MUTED)
    });
    wrapped(
        f,
        path,
        0,
        &app.items[app.index].path.to_string_lossy(),
        MUTED,
    );
}

fn receive(f: &mut Frame, area: Rect, app: &App) {
    let [code, folder] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(if area.height >= 14 { 6 } else { 4 }),
    ])
    .areas(area);
    let body = panel(f, code, "接收文件", "六位取件码", BLUE);
    let y = body.height.saturating_sub(5) / 2;
    let mut digits = Line::default();
    for i in 0..6 {
        if i > 0 {
            digits.push_span(if i == 3 { "   " } else { " " });
        }
        let c = app.code.as_bytes().get(i).copied().unwrap_or(b'_') as char;
        let span = format!("  {c}  ").bold();
        digits.push_span(if i == app.code.len() {
            span.bg(BLUE).fg(BG)
        } else if i < app.code.len() {
            span.fg(MINT).bg(FOCUS)
        } else {
            span.fg(MUTED).bg(RAISED)
        });
    }
    center(f, body, y + 1, digits);
    let hint = if app.code.len() == 6 {
        "确认保存位置后按 Enter 接收"
    } else {
        "直接输入数字，或按 V 粘贴取件码或链接"
    };
    center(f, body, y + 3, hint.fg(MUTED));
    let body = panel(
        f,
        folder,
        "保存到",
        if cfg!(windows) {
            "W 系统选择   B 浏览   D 编辑"
        } else {
            "B 浏览   D 编辑"
        },
        MINT,
    );
    wrapped(f, body, 0, &app.settings.folder.to_string_lossy(), INK);
    line(
        f,
        body,
        body.height.max(4) - 1,
        "校验通过后保存，同名文件自动编号。",
        MUTED,
    );
}

fn settings(f: &mut Frame, area: Rect, app: &App) {
    let body = panel(f, area, "连接与存储", "修改后自动保存", MINT);
    let stride = (body.height / 3).clamp(3, 6);
    let start = body.height.saturating_sub(3 * stride) / 2;
    for (i, (title, value, hint)) in [
        ("服务器", app.settings.base.as_str(), "S 修改   T 测试"),
        (
            "接收目录",
            &*app.settings.folder.to_string_lossy(),
            if cfg!(windows) {
                "W 系统选择  B 浏览  D 编辑  O 打开"
            } else {
                "B 浏览   D 编辑   O 打开"
            },
        ),
        ("配置文件", &*app.config.to_string_lossy(), ""),
    ]
    .into_iter()
    .enumerate()
    {
        let y = start + i as u16 * stride;
        line(f, body, y, title, BLUE);
        f.render_widget(Line::raw(hint).right_aligned().fg(MUTED), row(body, y));
        wrapped(f, body, y + 1, value, INK);
    }
}

fn history(f: &mut Frame, area: Rect, app: &App) {
    let body = panel(
        f,
        area,
        "最近传输",
        &format!("本次运行  ·  {}/30", app.history.len()),
        MINT,
    );
    if app.history.is_empty() {
        let y = body.height.saturating_sub(3) / 2;
        center(f, body, y, "还没有传输记录".fg(INK).bold());
        center(
            f,
            body,
            y + 2,
            "完成或停止任务后，记录会显示在这里".fg(MUTED),
        );
        return;
    }
    let [records, detail] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(4)]).areas(body);
    list(f, records, app.history.len(), app.index, |i| {
        let r = &app.history[i];
        let p = &r.progress;
        let direction = if r.sending {
            "↑ 发送"
        } else {
            "↓ 接收"
        };
        let name = p.names.first().map_or("传输任务", String::as_str);
        let status = if p.failed {
            "未完成"
        } else if r.sending && p.relayed {
            "已上传"
        } else {
            "已完成"
        };
        (
            format!("{}  {direction}   {name}", r.time),
            format!("{}   {status}", size(p.total as u64)),
            if p.failed { RED } else { MINT },
        )
    });
    let r = &app.history[app.index];
    let p = &r.progress;
    line(f, detail, 0, "─".repeat(detail.width as usize), BORDER);
    line(f, detail, 1, &p.message, if p.failed { RED } else { MINT });
    line(f, detail, 2, p.names.join("  ·  "), MUTED);
    if r.share.is_some() {
        line(
            f,
            detail,
            3,
            format!("取件码 {}    C 复制取件码   L 复制链接", p.code),
            BLUE,
        );
    }
}

fn transfer(f: &mut Frame, area: Rect, app: &App, task: &Task) {
    let p = &task.progress;
    let ok = p.done && !p.failed;
    let sending = app.page == Page::Send;
    let color = if p.failed {
        RED
    } else if ok || sending {
        MINT
    } else {
        BLUE
    };
    let route = if p.relayed || (sending && app.relay) {
        "服务器中转"
    } else if ok {
        "点对点直连"
    } else {
        "直连优先"
    };
    let what = if sending {
        "发送文件"
    } else {
        "接收文件"
    };
    let ratio = if ok {
        1.0
    } else {
        (p.transferred as f64 / p.total.max(1) as f64).clamp(0., 1.)
    };
    let compact = area.height < 14;
    let [stats, files] = Layout::vertical([
        Constraint::Length(if compact { 8 } else { 10 }),
        Constraint::Fill(1),
    ])
    .areas(area);
    let body = panel(f, stats, what, route, color);
    let msg = if task.stopping && !p.done {
        "正在停止…"
    } else {
        &p.message
    };
    wrapped(f, body, 0, msg, color);
    let bytes = if ok { p.total } else { p.transferred };
    let speed = if p.speed > 0 {
        format!("  {}/s", size(p.speed as u64))
    } else {
        String::new()
    };
    let amount = format!("{} / {}{speed}", size(bytes as u64), size(p.total as u64));
    let done = (body.width as f64 * ratio) as usize;
    f.render_widget(
        Line::from(vec![
            "━".repeat(done).fg(color),
            "━".repeat(body.width as usize - done).fg(BORDER),
        ]),
        row(body, 2),
    );
    line(f, body, 3, format!("{:.0}%", ratio * 100.), INK);
    f.render_widget(Line::raw(amount).right_aligned().fg(MUTED), row(body, 3));
    let info = if compact { 4 } else { 5 };
    if let Some(link) = app.share() {
        let pin = format!("  {}  ", clean(&p.code));
        center(
            f,
            body,
            info,
            Line::from(vec![
                "取件码  ".fg(MUTED),
                pin.fg(BG).bg(MINT).bold(),
                "   C 复制   L 复制链接".fg(INK),
            ]),
        );
        center(f, body, body.height - 1, clean(&link).fg(BLUE));
    } else if p.failed {
        line(f, body, info, "E 复制完整提示，返回后可重试。", MUTED);
    } else if !sending {
        line(f, body, info, "接收目录    C 复制路径    O 打开", BLUE);
        wrapped(
            f,
            body,
            info + 1,
            &app.settings.folder.to_string_lossy(),
            INK,
        );
    } else if ok {
        center(f, body, info, "对方已接收并完成校验".fg(MINT));
    }
    let body = panel(
        f,
        files,
        "文件清单",
        &format!("共 {} 项", p.names.len()),
        BLUE,
    );
    list(f, body, p.names.len(), task.index, |i| {
        (p.names[i].clone(), String::new(), MUTED)
    });
}

fn browser(f: &mut Frame, area: Rect, b: &Browser, app: &App) {
    let (title, meta) = if b.picking_folder {
        ("选择接收目录", "空格 选定当前目录".into())
    } else {
        ("选择文件", format!("已选 {} 项", app.items.len()))
    };
    let body = panel(f, area, title, &meta, MINT);
    let [path, search, files] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Fill(1),
    ])
    .areas(body);
    wrapped(f, path, 0, &b.folder.to_string_lossy(), BLUE);
    let hint = match &b.filter {
        Some(query) => format!(" / {}_    {} 项", clean(query), b.visible.len()),
        None => " 输入名称筛选    ← 上级目录".into(),
    };
    f.render_widget(Block::new().bg(RAISED), search);
    line(
        f,
        search,
        0,
        hint,
        if b.filter.is_some() { MINT } else { MUTED },
    );
    if b.visible.is_empty() {
        center(
            f,
            files,
            files.height / 2,
            "没有匹配项，按 Esc 返回".fg(MUTED),
        );
    }
    list(f, files, b.visible.len(), b.index, |i| {
        let e = b.entry(i).unwrap();
        if e.dir {
            (format!("    {}/", e.name), "目录".into(), BLUE)
        } else if app.items.iter().any(|it| it.path == e.path) {
            (format!("[x] {}", e.name), "已选".into(), MINT)
        } else {
            (format!("[ ] {}", e.name), String::new(), MUTED)
        }
    });
}

fn modal(f: &mut Frame, area: Rect, width: u16, height: u16, title: &str) -> Rect {
    let area = area.inner(Margin::new(
        area.width.saturating_sub(width) / 2,
        area.height.saturating_sub(height) / 2,
    ));
    f.render_widget(Clear, area);
    panel(f, area, title, "Esc 返回", MINT)
}

fn editor(f: &mut Frame, area: Rect, e: &Editor) {
    let (title, example) = match e.field {
        Field::File => ("添加文件", "输入文件路径，支持相对路径"),
        Field::Code => ("取件码或分享链接", "链接只用于提取取件码，服务器保持不变"),
        Field::Folder => ("接收目录", "输入已有文件夹的路径"),
        Field::Server => ("服务器地址", "例如 https://example.org"),
    };
    let body = modal(f, area, 84, 8, title);
    let mut start = 0;
    let before = &e.text[..e.cursor];
    let mut width = before.width();
    for (i, c) in before.char_indices() {
        if width < body.width as usize {
            break;
        }
        start = i + c.len_utf8();
        width = width.saturating_sub(c.width().unwrap_or(0));
    }
    line(
        f,
        body,
        0,
        if e.selected {
            "直接输入以替换原值，按方向键局部修改"
        } else {
            example
        },
        MUTED,
    );
    let input = row(body, 2);
    f.render_widget(Block::new().bg(BG), input);
    let value = clean(&e.text[start..]);
    f.render_widget(
        if e.selected {
            value.fg(BG).bg(BLUE)
        } else {
            value.fg(INK)
        },
        input,
    );
    actions(
        f,
        row(body, 4),
        &[("Enter", "确认"), ("Ctrl+U", "清空"), ("Ctrl+V", "粘贴")],
    );
    f.set_cursor_position((body.x + width as u16, body.y + 2));
}

type Hints = &'static [(&'static str, &'static str)];

fn hints(app: &App) -> Hints {
    match &app.overlay {
        Some(Overlay::Edit(_)) => &[
            ("←→", "移动光标"),
            ("Home / End", "首尾"),
            ("Ctrl+A", "全选"),
        ],
        Some(Overlay::Browse(b)) if b.picking_folder => {
            &[("空格", "选当前目录"), ("Enter", "进入"), ("Esc", "返回")]
        }
        Some(Overlay::Browse(_)) => &[
            ("Enter", "打开或添加"),
            ("空格", "多选"),
            ("Tab", "完成"),
            ("Esc", "返回"),
        ],
        Some(Overlay::Confirm { .. }) => &[("Esc", "继续传输"), ("Y", "确认停止")],
        Some(Overlay::Help) => &[("Esc", "返回")],
        None if app.task.as_ref().is_some_and(|t| t.progress.done) => {
            &[("Enter", "返回"), ("E", "复制结果"), ("Q", "退出")]
        }
        None if app.task.is_some() => {
            &[("Esc", "停止传输"), ("↑↓", "文件清单"), ("Q", "停止并退出")]
        }
        None => match app.page {
            Page::Send if app.items.is_empty() => &[
                ("V", "粘贴路径或取件码"),
                ("S", "服务器"),
                ("T", "测试连接"),
            ],
            Page::Send => &[
                ("Enter", "发送"),
                ("B", "添加"),
                ("Del", "移除"),
                ("X", "清空"),
                ("A", "输入路径"),
            ],
            Page::Receive if app.code.len() == 6 => &[
                ("Enter", "接收"),
                ("X", "清空"),
                ("O", "打开目录"),
                ("Esc", "返回"),
            ],
            Page::Receive => &[
                ("V", "粘贴"),
                ("I", "输入链接"),
                ("X", "清空"),
                ("Esc", "返回"),
            ],
            Page::History if app.history.is_empty() => &[("Esc", "返回首页")],
            Page::History => &[("↑↓", "选择记录"), ("X", "清空记录"), ("Esc", "返回")],
            Page::Settings => &[
                ("Enter", "改服务器"),
                ("T", "测试连接"),
                ("B", "改目录"),
                ("Esc", "返回"),
            ],
        },
    }
}

pub fn draw(f: &mut Frame, app: &App) {
    let screen = f.area();
    f.render_widget(Block::new().bg(BG).fg(INK), screen);
    if screen.width < 52 || screen.height < 18 {
        f.render_widget(
            Paragraph::new("请放大终端至 52 × 18 以上")
                .wrap(Wrap { trim: true })
                .fg(GOLD),
            screen,
        );
        return;
    }
    let margin = if screen.width >= 96 { 4 } else { 2 };
    let area = screen.inner(Margin::new(
        margin.max(screen.width.saturating_sub(116) / 2),
        u16::from(screen.height >= 23),
    ));
    let [head, body, status, keys] = Layout::vertical([
        Constraint::Length(4),
        Constraint::Fill(1),
        Constraint::Length(2),
        Constraint::Length(1),
    ])
    .areas(area);
    header(f, head, app);
    match &app.overlay {
        Some(Overlay::Browse(b)) => browser(f, body, b, app),
        Some(Overlay::Edit(e)) => editor(f, body, e),
        Some(Overlay::Confirm { exit }) => {
            let inner = modal(
                f,
                body,
                58,
                6,
                if *exit {
                    "停止传输并退出？"
                } else {
                    "停止传输？"
                },
            );
            line(
                f,
                inner,
                0,
                "停止后无法继续本次任务，中转文件会保留。",
                GOLD,
            );
            line(f, inner, 2, "Y 停止    Esc 继续传输", INK);
        }
        Some(Overlay::Help) => {
            let inner = modal(f, body, 70, 13, "快捷键");
            for (n, (k, s)) in [
                ("切换", "Tab / ← → 切页   F1 – F4 直达"),
                ("连接", "S 服务器   T 测试   Ctrl+O 选文件"),
                ("选择", "↑↓ / J K 移动    PgUp / PgDn 翻页"),
                ("发送", "B 浏览  A 输入路径  M 切换模式"),
                ("接收", "V 粘贴  I 输入链接  D 改目录"),
                ("任务", "C 复制取件码或路径   L 复制链接"),
                ("退出", "Esc 返回或停止传输   Q 退出"),
            ]
            .iter()
            .enumerate()
            {
                f.render_widget(
                    Line::from(vec![k.fg(BLUE), "    ".into(), s.fg(INK)]),
                    row(inner, n as u16 + 1),
                );
            }
        }
        None => {
            if let Some(t) = &app.task {
                transfer(f, body, app, t)
            } else {
                match app.page {
                    Page::Send => send(f, body, app),
                    Page::Receive => receive(f, body, app),
                    Page::History => history(f, body, app),
                    Page::Settings => settings(f, body, app),
                }
            }
        }
    }
    if !app.notice.is_empty() {
        wrapped(f, status, 0, &app.notice, GOLD);
    }
    actions(f, keys, hints(app));
}
