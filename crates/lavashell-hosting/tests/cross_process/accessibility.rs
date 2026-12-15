// SPDX-License-Identifier: GPL-3.0-only
use crate::host_side::{
    APP_ID, SIXTY_HERTZ, ScriptedInput, finish_guest, new_script, play, spawn_guest,
};
use crate::shown::{GRAFT_SIZE, GraftShows, HOST_SIZE, PADDING, shows};
use crate::{TestError, TestResult};
use accesskit::{
    Action, ActionRequest, NodeId as NativeId, Role as NativeRole, TreeId, TreeUpdate,
};
use lavashell_core::accessibility::{
    AccessibleNode, AccessibleState, AccessibleText, AccessibleTextRun, ActionKinds, LiveRegion,
    Relations, Role,
};
use lavashell_core::geometry::{Axis, Color, Rect};
use lavashell_core::ui::{Modifier, NodeId, Ui};
use lavashell_core::units::{Dp, DpExt};
use lavashell_core::view::View;
use lavashell_draw::WorkingImage;
use lavashell_hosting::{
    GuestDetached, HostedProcess, HostedProcessReport, MalformedAccessibility, serve_hosted_view,
};
use lavashell_hosting_protocol::{
    AccessibilityChange, AccessibilityControl, AccessibilityHead, AccessibilityRevision,
    AttachedInput, AttachedOutput, FrameReader, FrameWriter, GuestHello, GuestList, GuestToHost,
    HelloReader, HostMessage, HostToGuest, ListFlow, ListPull, SendProgress, SocketReader,
    SocketWriter, UpdateBase,
};
use lavashell_platform::AccessibilityRequest;
use lavashell_runtime::App;
use lavashell_runtime::window::Window;
use lavashell_test_fixtures::NoText;
use lavashell_test_fixtures::child_test::running_as_child;
use lavashell_test_platform::{AppWakeSender, AppWakes, app_wakes};
use rustix::event::{PollFd, PollFlags, poll};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, OnceLock};

const BLUE: Color = Color::rgb(0x0020_40E0);
const GREEN: Color = Color::rgb(0x0020_C020);
const GUEST_BUTTON_LABEL: &str = "Guest Action";
const IDLE_LABEL: &str = "Guest Idle";
const ACTIVATED_LABEL: &str = "Guest Activated";
const BUTTON_OFFSET_X: f64 = 10.0;
const BUTTON_OFFSET_Y: f64 = 12.0;
const BUTTON_WIDTH: f64 = 60.0;
const BUTTON_HEIGHT: f64 = 30.0;
const INSIDE_GRAFT_X: u32 = 30;
const INSIDE_GRAFT_Y: u32 = 30;

fn socket_from_stdin() -> io::Result<UnixStream> {
    Ok(UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?))
}

fn is_green(pixels: &WorkingImage, x: u32, y: u32) -> bool {
    let [red, green, blue] = pixels.pixel(x, y).color_channels();
    green > red + 0.2 && green > blue + 0.2
}

fn is_blue(pixels: &WorkingImage, x: u32, y: u32) -> bool {
    let [red, green, blue] = pixels.pixel(x, y).color_channels();
    blue > red + 0.2 && blue > green + 0.2
}

fn wake_observer(wakes: AppWakeSender) -> impl FnMut(HostedProcessReport<'_>) + 'static {
    move |report| match report {
        HostedProcessReport::SceneArrived(_)
        | HostedProcessReport::AccessibilityArrived(_)
        | HostedProcessReport::SurfaceUpdated(_) => {
            wakes.wake();
        }
        HostedProcessReport::Detached(_) => wakes.end(),
    }
}

fn serve_custom_guest(compose: impl FnMut(&mut Ui) + 'static) -> TestResult {
    let view = View::new(lavashell_test_fixtures::facts(), compose);
    Ok(serve_hosted_view(socket_from_stdin()?, view, NoText)?)
}

fn connect_host_app(socket: UnixStream) -> Result<(App, AppWakes), TestError> {
    let (waking, wakes) = app_wakes();
    let mut app = App::new().facts(lavashell_test_fixtures::facts());
    let process = HostedProcess::connect(&app.hosted_views(), socket, wake_observer(waking))?;
    app.window(
        Window::new("Host", APP_ID).size(HOST_SIZE.width, HOST_SIZE.height),
        move |ui| {
            ui.layout(
                Axis::Horizontal,
                Modifier::new()
                    .size(HOST_SIZE.width, HOST_SIZE.height)
                    .padding(PADDING),
                |ui| {
                    process.graft(ui, GRAFT_SIZE, Modifier::new());
                },
            );
        },
    )?;
    Ok((app, wakes))
}

fn find_node_by_label<'a>(tree: &'a TreeUpdate, label: &str) -> Option<&'a accesskit::Node> {
    tree.nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label))
        .map(|(_, node)| node)
}

fn find_node_id_by_label(tree: &TreeUpdate, label: &str) -> Option<NativeId> {
    tree.nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label))
        .map(|(id, _)| *id)
}

fn action_on_label(tree: &TreeUpdate, label: &str, action: Action) -> Option<ActionRequest> {
    let target_node = find_node_id_by_label(tree, label)?;
    Some(ActionRequest {
        action,
        target_tree: TreeId::ROOT,
        target_node,
        data: None,
    })
}

fn last_published_tree(requests: &[AccessibilityRequest]) -> Option<&TreeUpdate> {
    requests.iter().rev().find_map(|request| match request {
        AccessibilityRequest::Publish { tree, .. } => Some(tree.as_ref()),
        AccessibilityRequest::SetWindowFocus { .. } => None,
    })
}

fn wait_for_writable(socket: &UnixStream) -> io::Result<()> {
    let mut fds = [PollFd::new(socket, PollFlags::OUT)];
    loop {
        match poll(&mut fds, None) {
            Ok(_) => return Ok(()),
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(io::Error::from(error)),
        }
    }
}

fn flush_output(socket: &UnixStream, output: &mut AttachedOutput) -> TestResult {
    while output.send()? != SendProgress::AllSent {
        wait_for_writable(socket)?;
    }
    Ok(())
}

fn flush_accessibility_list(
    socket: &UnixStream,
    writer: &mut SocketWriter<GuestToHost>,
    flow: &mut ListFlow<AccessibilityHead, std::vec::IntoIter<AccessibilityChange>>,
) -> TestResult {
    while writer.write_list(flow)? != SendProgress::AllSent {
        wait_for_writable(socket)?;
    }
    Ok(())
}

fn sample_node(id: u64) -> AccessibleNode {
    AccessibleNode {
        id: NodeId(id),
        role: Role::Group,
        heading_level: None,
        name: None,
        description: None,
        value: None,
        bounds: Rect::new(0.dp(), 0.dp(), 10.dp(), 10.dp()),
        visible_bounds: None,
        children: Vec::new(),
        state: AccessibleState::default(),
        actions: ActionKinds::default(),
        relations: Relations::default(),
        live: LiveRegion::Off,
        range: None,
        collection: None,
        item: None,
        text: None,
    }
}

#[test]
fn activating_accessibility_publishes_the_guest_tree_with_translated_bounds() -> TestResult {
    if running_as_child() {
        return serve_custom_guest(|ui| {
            ui.layout(
                Axis::Vertical,
                Modifier::new()
                    .size(GRAFT_SIZE.width, GRAFT_SIZE.height)
                    .background(BLUE)
                    .padding_xy(Dp::new(BUTTON_OFFSET_X), Dp::new(BUTTON_OFFSET_Y)),
                |ui| {
                    ui.spacer(
                        Dp::new(BUTTON_WIDTH),
                        Dp::new(BUTTON_HEIGHT),
                        Modifier::new()
                            .semantics_with(|semantics| semantics.role = Some(Role::Button))
                            .accessible_name(GUEST_BUTTON_LABEL)
                            .on_activate(|_| {})
                            .background(GREEN),
                    );
                },
            );
        });
    }

    let (guest, socket) = spawn_guest()?;
    let (app, wakes) = connect_host_app(socket)?;
    let recorded = play(
        app,
        new_script()
            .record_until_shown(APP_ID, &wakes, SIXTY_HERTZ, |pixels| {
                is_blue(pixels, 22, 22)
            })
            .activate_accessibility(APP_ID)
            .wait_for_accessibility(APP_ID, &wakes, |tree| {
                find_node_by_label(tree, GUEST_BUTTON_LABEL).is_some()
            }),
    )?;
    let tree = last_published_tree(recorded.accessibility_requests())
        .ok_or(TestError::NoAccessibilityTree)?;
    let button =
        find_node_by_label(tree, GUEST_BUTTON_LABEL).ok_or(TestError::NoAccessibilityTree)?;
    assert_eq!(button.role(), NativeRole::Button);
    assert!(button.supports_action(Action::Click));
    let expected_x = PADDING.get() + BUTTON_OFFSET_X;
    let expected_y = PADDING.get() + BUTTON_OFFSET_Y;
    assert_eq!(
        button.bounds(),
        Some(accesskit::Rect::new(
            expected_x,
            expected_y,
            expected_x + BUTTON_WIDTH,
            expected_y + BUTTON_HEIGHT,
        ))
    );
    finish_guest(guest)
}

#[test]
fn an_accessibility_action_on_a_guest_node_runs_in_the_guest_and_updates_both_scene_and_tree()
-> TestResult {
    if running_as_child() {
        return serve_custom_guest(|ui| {
            let activated = ui.state("activated", || false);
            let label = if activated.get() {
                ACTIVATED_LABEL
            } else {
                IDLE_LABEL
            };
            let fill = if activated.get() { GREEN } else { BLUE };
            let activating = activated.clone();
            ui.spacer(
                GRAFT_SIZE.width,
                GRAFT_SIZE.height,
                Modifier::new()
                    .semantics_with(|semantics| semantics.role = Some(Role::Button))
                    .accessible_name(label)
                    .on_activate(move |_| activating.set(true))
                    .background(fill),
            );
        });
    }

    let (guest, socket) = spawn_guest()?;
    let (app, wakes) = connect_host_app(socket)?;
    let recorded = play(
        app,
        new_script()
            .record_until_shown(APP_ID, &wakes, SIXTY_HERTZ, |pixels| {
                is_blue(pixels, INSIDE_GRAFT_X, INSIDE_GRAFT_Y)
            })
            .activate_accessibility(APP_ID)
            .wait_for_accessibility(APP_ID, &wakes, |tree| {
                find_node_by_label(tree, IDLE_LABEL).is_some()
            })
            .accessibility_action(APP_ID, |tree| {
                action_on_label(tree, IDLE_LABEL, Action::Click)
            })
            .wait_for_accessibility(APP_ID, &wakes, |tree| {
                find_node_by_label(tree, ACTIVATED_LABEL).is_some()
            })
            .record_until_shown(APP_ID, &wakes, SIXTY_HERTZ, |pixels| {
                is_green(pixels, INSIDE_GRAFT_X, INSIDE_GRAFT_Y)
            }),
    )?;
    let tree = last_published_tree(recorded.accessibility_requests())
        .ok_or(TestError::NoAccessibilityTree)?;
    assert!(find_node_by_label(tree, ACTIVATED_LABEL).is_some());
    assert!(find_node_by_label(tree, IDLE_LABEL).is_none());
    finish_guest(guest)
}

#[test]
fn focusing_a_guest_node_by_accessibility_moves_host_focus_and_routes_keyboard_input() -> TestResult
{
    if running_as_child() {
        return serve_custom_guest(|ui| {
            let activated = ui.state("activated", || false);
            let label = if activated.get() {
                ACTIVATED_LABEL
            } else {
                IDLE_LABEL
            };
            let fill = if activated.get() { GREEN } else { BLUE };
            let activating = activated.clone();
            ui.spacer(
                GRAFT_SIZE.width,
                GRAFT_SIZE.height,
                Modifier::new()
                    .semantics_with(|semantics| semantics.role = Some(Role::Button))
                    .accessible_name(label)
                    .focusable(true)
                    .on_activate(move |_| activating.set(true))
                    .background(fill),
            );
        });
    }

    let (guest, socket) = spawn_guest()?;
    let (app, wakes) = connect_host_app(socket)?;
    let recorded = play(
        app,
        new_script()
            .record_until_shown(APP_ID, &wakes, SIXTY_HERTZ, |pixels| {
                is_blue(pixels, INSIDE_GRAFT_X, INSIDE_GRAFT_Y)
            })
            .activate_accessibility(APP_ID)
            .wait_for_accessibility(APP_ID, &wakes, |tree| {
                find_node_by_label(tree, IDLE_LABEL).is_some()
            })
            .accessibility_action(APP_ID, |tree| {
                action_on_label(tree, IDLE_LABEL, Action::Focus)
            })
            .wait_for_accessibility(APP_ID, &wakes, |tree| {
                find_node_id_by_label(tree, IDLE_LABEL) == Some(tree.focus)
            })
            .press_space(1)
            .record_until_shown(APP_ID, &wakes, SIXTY_HERTZ, |pixels| {
                is_green(pixels, INSIDE_GRAFT_X, INSIDE_GRAFT_Y)
            }),
    )?;
    let tree = last_published_tree(recorded.accessibility_requests())
        .ok_or(TestError::NoAccessibilityTree)?;
    assert_eq!(
        find_node_id_by_label(tree, ACTIVATED_LABEL),
        Some(tree.focus)
    );
    finish_guest(guest)
}

#[test]
fn detaching_a_killed_guest_removes_its_accessible_nodes_from_the_host_tree() -> TestResult {
    if running_as_child() {
        return serve_custom_guest(|ui| {
            ui.spacer(
                GRAFT_SIZE.width,
                GRAFT_SIZE.height,
                Modifier::new()
                    .semantics_with(|semantics| semantics.role = Some(Role::Button))
                    .accessible_name(GUEST_BUTTON_LABEL)
                    .on_activate(|_| {})
                    .background(BLUE),
            );
        });
    }

    let (guest, socket) = spawn_guest()?;
    let (app, wakes) = connect_host_app(socket)?;
    let recorded = play(
        app,
        new_script()
            .record_until_shown(APP_ID, &wakes, SIXTY_HERTZ, |pixels| {
                is_blue(pixels, INSIDE_GRAFT_X, INSIDE_GRAFT_Y)
            })
            .activate_accessibility(APP_ID)
            .wait_for_accessibility(APP_ID, &wakes, |tree| {
                find_node_by_label(tree, GUEST_BUTTON_LABEL).is_some()
            })
            .perform(move || guest.kill().map(|ended| assert!(!ended.success())))
            .record_until_shown(APP_ID, &wakes, SIXTY_HERTZ, |pixels| {
                shows(pixels, |shown| shown.graft == GraftShows::BrokenBox)
            })
            .wait_for_accessibility(APP_ID, &wakes, |tree| {
                find_node_by_label(tree, GUEST_BUTTON_LABEL).is_none()
            }),
    )?;
    let tree = last_published_tree(recorded.accessibility_requests())
        .ok_or(TestError::NoAccessibilityTree)?;
    assert!(find_node_by_label(tree, GUEST_BUTTON_LABEL).is_none());
    Ok(())
}

fn serve_malformed_accessibility_guest(root: NodeId, nodes: Vec<AccessibleNode>) -> TestResult {
    let socket = socket_from_stdin()?;
    let mut output = AttachedOutput::new(socket.try_clone()?);
    GuestHello::CURRENT.write_to(&mut FrameWriter::new(&mut output))?;
    flush_output(&socket, &mut output)?;
    let input = AttachedInput::new(socket.try_clone()?);
    let mut hello = HelloReader::new(FrameReader::new(input));
    let agreed = hello.read_host_answer(GuestHello::CURRENT)?;
    let mut reader = SocketReader::<HostToGuest>::new(hello.into_frames(), agreed);
    let mut writer = SocketWriter::<GuestToHost>::new(FrameWriter::new(output), agreed);
    let mut a11y_flow: ListFlow<AccessibilityHead, std::vec::IntoIter<AccessibilityChange>> =
        ListFlow::accessibility();
    let mut pulled_a11y = false;
    let mut activated = false;
    while !(pulled_a11y && activated) {
        let Some(attached) = reader.read()? else {
            return Ok(());
        };
        drop(attached.attachments);
        match attached.read {
            HostMessage::Pull(ListPull {
                list: GuestList::Accessibility,
                count,
            }) => {
                a11y_flow.pull(count);
                pulled_a11y = true;
            }
            HostMessage::Accessibility(AccessibilityControl::Activate) => {
                activated = true;
            }
            _ => {}
        }
    }
    a11y_flow.replace(
        AccessibilityHead {
            revision: AccessibilityRevision(1),
            base: UpdateBase::Empty,
            root,
            focus: None,
        },
        nodes
            .into_iter()
            .map(|node| AccessibilityChange::Set(Box::new(node)))
            .collect::<Vec<_>>()
            .into_iter(),
    )?;
    flush_accessibility_list(&socket, &mut writer, &mut a11y_flow)?;
    loop {
        match reader.read() {
            Ok(Some(attached)) => drop(attached.attachments),
            Ok(None) => return Ok(()),
            Err(lavashell_hosting_protocol::SocketReadError::Message(
                lavashell_hosting_protocol::MessageReadError::Frame(
                    lavashell_hosting_protocol::FrameReadError::Read(ref io_error),
                ),
            )) if io_error.kind() == io::ErrorKind::ConnectionReset => {
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn verify_malformed_guest_detaches(expected: MalformedAccessibility) -> TestResult {
    let (guest, socket) = spawn_guest()?;
    let (waking, wakes) = app_wakes();
    let observed = Arc::new(OnceLock::new());
    let observed_detach = Arc::clone(&observed);
    let mut app = App::new().facts(lavashell_test_fixtures::facts());
    let process =
        HostedProcess::connect(&app.hosted_views(), socket, move |report| match report {
            HostedProcessReport::SceneArrived(_)
            | HostedProcessReport::AccessibilityArrived(_)
            | HostedProcessReport::SurfaceUpdated(_) => {
                waking.wake();
            }
            HostedProcessReport::Detached(reason) => {
                let cause = match reason {
                    GuestDetached::InvalidAccessibility(cause) => Some(*cause),
                    _ => None,
                };
                assert!(observed_detach.set(cause).is_ok());
                waking.end();
            }
        })?;
    app.window(
        Window::new("Host", APP_ID).size(HOST_SIZE.width, HOST_SIZE.height),
        move |ui| {
            ui.layout(
                Axis::Horizontal,
                Modifier::new()
                    .size(HOST_SIZE.width, HOST_SIZE.height)
                    .padding(PADDING),
                |ui| {
                    process.graft(ui, GRAFT_SIZE, Modifier::new());
                },
            );
        },
    )?;
    let recorded = play(
        app,
        new_script()
            .activate_accessibility(APP_ID)
            .record_until_shown(APP_ID, &wakes, SIXTY_HERTZ, |pixels| {
                shows(pixels, |shown| shown.graft == GraftShows::BrokenBox)
            }),
    )?;
    assert!(!recorded.frames().is_empty());
    let actual = observed.get().copied().flatten();
    assert_eq!(actual, Some(expected));
    finish_guest(guest)
}

#[test]
fn a_guest_sending_an_accessibility_tree_without_its_root_is_detached() -> TestResult {
    if running_as_child() {
        return serve_malformed_accessibility_guest(NodeId(42), vec![sample_node(0)]);
    }
    verify_malformed_guest_detaches(MalformedAccessibility::MissingRoot(NodeId(42)))
}

#[test]
fn a_guest_sending_a_dangling_accessibility_child_is_detached_without_crashing() -> TestResult {
    if running_as_child() {
        let mut root = sample_node(0);
        root.children = vec![NodeId(99)];
        return serve_malformed_accessibility_guest(NodeId(0), vec![root]);
    }
    verify_malformed_guest_detaches(MalformedAccessibility::DanglingChild {
        parent: NodeId(0),
        child: NodeId(99),
    })
}

#[test]
fn a_guest_sending_overflowing_text_run_lengths_is_detached_without_crashing() -> TestResult {
    if running_as_child() {
        let mut root = sample_node(0);
        root.role = Role::Text;
        root.text = Some(AccessibleText {
            value: "a".into(),
            runs: vec![AccessibleTextRun {
                start: 0,
                text: "a".into(),
                line: 0,
                selectable_lengths: vec![usize::MAX, 2],
                ..AccessibleTextRun::default()
            }],
            ..AccessibleText::default()
        });
        return serve_malformed_accessibility_guest(NodeId(0), vec![root]);
    }
    verify_malformed_guest_detaches(MalformedAccessibility::InvalidTextRun { node: NodeId(0) })
}

#[test]
fn deactivating_and_reactivating_accessibility_hides_stale_nodes_until_guest_resumes() -> TestResult
{
    if running_as_child() {
        return serve_custom_guest(|ui| {
            let activated = ui.state("activated", || false);
            let label = if activated.get() {
                ACTIVATED_LABEL
            } else {
                IDLE_LABEL
            };
            let activating = activated.clone();
            ui.spacer(
                GRAFT_SIZE.width,
                GRAFT_SIZE.height,
                Modifier::new()
                    .semantics_with(|semantics| semantics.role = Some(Role::Button))
                    .accessible_name(label)
                    .on_activate(move |_| activating.set(true))
                    .background(BLUE),
            );
        });
    }

    let (guest, socket) = spawn_guest()?;
    let (app, wakes) = connect_host_app(socket)?;
    let recorded = play(
        app,
        new_script()
            .record_until_shown(APP_ID, &wakes, SIXTY_HERTZ, |pixels| {
                is_blue(pixels, INSIDE_GRAFT_X, INSIDE_GRAFT_Y)
            })
            .activate_accessibility(APP_ID)
            .wait_for_accessibility(APP_ID, &wakes, |tree| {
                find_node_by_label(tree, IDLE_LABEL).is_some()
            })
            .deactivate_accessibility(APP_ID)
            .activate_accessibility(APP_ID)
            .wait_for_accessibility(APP_ID, &wakes, |tree| {
                find_node_by_label(tree, IDLE_LABEL).is_some()
            })
            .accessibility_action(APP_ID, |tree| {
                action_on_label(tree, IDLE_LABEL, Action::Click)
            })
            .wait_for_accessibility(APP_ID, &wakes, |tree| {
                find_node_by_label(tree, ACTIVATED_LABEL).is_some()
            }),
    )?;
    let published_trees: Vec<&TreeUpdate> = recorded
        .accessibility_requests()
        .iter()
        .filter_map(|request| match request {
            AccessibilityRequest::Publish { tree, .. } => Some(tree.as_ref()),
            AccessibilityRequest::SetWindowFocus { .. } => None,
        })
        .collect();
    let saw_reactivation_without_stale_guest = published_trees.windows(2).any(|pair| {
        find_node_by_label(pair[0], IDLE_LABEL).is_some()
            && find_node_by_label(pair[1], IDLE_LABEL).is_none()
    });
    assert!(saw_reactivation_without_stale_guest);
    let tree = last_published_tree(recorded.accessibility_requests())
        .ok_or(TestError::NoAccessibilityTree)?;
    assert!(find_node_by_label(tree, ACTIVATED_LABEL).is_some());
    finish_guest(guest)
}
