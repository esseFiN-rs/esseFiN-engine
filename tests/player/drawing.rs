//! The drawing object of the player with an OpenGL context that has no window. Without one, nothing
//! is told.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use essefin_engine::video::player::{PlayOptions, Player, Screen, ScreenError, WindowSystem};
use tokio::time::sleep;

use crate::gl::{Gl, SIZE};
use crate::stage::{Stage, tell_drawn};

/// A thread that draws, as a program has one.
struct Drawer {
    orders: mpsc::Sender<Order>,
    wakes: Arc<AtomicU32>,
    thread: std::thread::JoinHandle<()>,
}

enum Order {
    /// A new context and a new screen, in place of what is there.
    Window(mpsc::Sender<Result<(), ScreenError>>),
    /// A second screen beside the first.
    Another(mpsc::Sender<Option<ScreenError>>),
    /// The pixel in the middle.
    Look(mpsc::Sender<[u8; 3]>),
    Gone,
}

fn screen(player: &Player, gl: &Gl, wakes: &Arc<AtomicU32>) -> Result<Screen, ScreenError> {
    let wakes = wakes.clone();
    // SAFETY: no system is named.
    unsafe { player.screen(WindowSystem::Unknown, gl.address(), move || _ = wakes.fetch_add(1, Ordering::Relaxed)) }
}

impl Drawer {
    fn new(player: Player) -> Option<Self> {
        if Gl::new().is_none() {
            eprintln!("skipped, there is no OpenGL without a window here");
            return None;
        }
        let (orders, get) = mpsc::channel();
        let wakes = Arc::new(AtomicU32::new(0));
        let w = wakes.clone();
        let thread = std::thread::spawn(move || {
            let mut window: Option<(Screen, Gl)> = None;
            loop {
                match get.recv_timeout(Duration::from_millis(5)) {
                    Ok(Order::Window(done)) => {
                        drop(window.take());
                        let gl = Gl::new().unwrap();
                        let made = screen(&player, &gl, &w);
                        let _ = done.send(made.as_ref().map(|_| ()).map_err(Clone::clone));
                        window = made.ok().map(|s| (s, gl));
                    }
                    Ok(Order::Another(done)) => {
                        let _ = done.send(screen(&player, &window.as_ref().unwrap().1, &w).err());
                    }
                    Ok(Order::Look(done)) => {
                        let _ = done.send(window.as_ref().unwrap().1.middle());
                    }
                    Ok(Order::Gone) => window = None,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
                if let Some((screen, gl)) = &window
                    && screen.frame_waits()
                {
                    screen.render(gl.framebuffer as i32, SIZE, SIZE).unwrap();
                    screen.swapped();
                }
            }
        });
        Some(Self { orders, wakes, thread })
    }

    fn ask<T>(&self, order: impl FnOnce(mpsc::Sender<T>) -> Order) -> T {
        let (done, wait) = mpsc::channel();
        self.orders.send(order(done)).unwrap();
        wait.recv().unwrap()
    }

    fn end(self) {
        drop(self.orders);
        self.thread.join().unwrap();
    }
}

fn is_grey(p: [u8; 3]) -> bool {
    p[0].abs_diff(p[1]) < 4 && p[1].abs_diff(p[2]) < 4
}

async fn draws(s: &Stage) {
    s.until("some pictures", |_| s.player.drawing().shown > 5).await;
}

#[test]
fn a_film_waits_for_its_screen_and_goes_on_with_another() {
    tell_drawn(async |s| {
        let Some(d) = Drawer::new(s.player.clone()) else { return };
        let (film, _file) = s.film(1, 60);
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.until("the cover", |p| p.cover.is_some() && p.playing.is_some()).await;
        sleep(Duration::from_millis(500)).await;
        assert!(s.now().cover.is_some() && s.at() == 0.0, "it waits");

        d.ask(Order::Window).unwrap();
        s.plays(&film).await;
        draws(s).await;
        assert_eq!(d.ask(Order::Another), Some(ScreenError::Taken));
        let (first, drawn) = (d.ask(Order::Look), s.player.drawing());
        assert!(is_grey(first) && drawn.on && drawn.size == (SIZE, SIZE) && drawn.drawn >= drawn.shown, "{first:?} {drawn:?}");
        assert!(d.wakes.load(Ordering::Relaxed) > 5);

        // The window goes: the sound goes on.
        d.orders.send(Order::Gone).unwrap();
        s.until("no screen", |_| !s.player.drawing().on).await;
        let before = s.at();
        s.until("the time goes on", |p| s.at() > before + 0.5 && p.playing.is_some()).await;
        // Another comes, with a context of its own.
        d.ask(Order::Window).unwrap();
        draws(s).await;
        let second = d.ask(Order::Look);
        assert!(is_grey(second) && second[0] > first[0], "the film got brighter: {first:?}, {second:?}");
        assert_eq!(s.now().playing.unwrap().item.id, film.id);
        assert_eq!(s.told("/Sessions/Playing").len(), 1, "for the server nothing happened");

        // The player may end before the window does.
        assert!(tokio::task::block_in_place(|| s.player.close(Duration::from_secs(10))));
        d.ask(Order::Window).unwrap_err();
        d.end();
    });
}

#[test]
fn a_film_without_sound_survives_a_change_of_window() {
    tell_drawn(async |s| {
        let Some(d) = Drawer::new(s.player.clone()) else { return };
        let (film, _file) = s.silent_film(1, 60);
        d.ask(Order::Window).unwrap();
        s.player.play(vec![film.clone()], PlayOptions::default());
        s.plays(&film).await;
        s.until("two seconds", |_| s.at() > 2.0).await;
        d.ask(Order::Window).unwrap();
        s.until("no screen", |_| s.player.drawing().shown < 5).await;
        draws(s).await;
        s.until("the film where it was", |p| p.open && p.cover.is_none() && s.at() > 2.0).await;
        d.end();
    });
}
