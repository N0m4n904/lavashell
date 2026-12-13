// SPDX-License-Identifier: GPL-3.0-only
use super::test_error::LayerTestError;
use super::*;
use crate::native::wire_messages::WireMessage;
use crate::test_error::TestError;
use lavashell_core::prelude::{
    Density, DpExt, FrameTime, PixelScale, Rect, ScaledViewport, Size, Viewport,
};
use lavashell_platform::{CommitOutcome, FrameOutcome, PresentFrame, SurfaceControl};
use layer_client::{LayerClient, top_bar};

const ACK_CONFIGURE: u16 = zwlr_layer_surface_v1::REQ_ACK_CONFIGURE_OPCODE;
const SET_INPUT_REGION: u16 = wl_surface::REQ_SET_INPUT_REGION_OPCODE;
const SET_BUFFER_SCALE: u16 = wl_surface::REQ_SET_BUFFER_SCALE_OPCODE;
const FRAME: u16 = wl_surface::REQ_FRAME_OPCODE;
const COMMIT: u16 = wl_surface::REQ_COMMIT_OPCODE;

fn present(client: &mut LayerClient, frame: &PresentFrame) -> Result<Vec<WireMessage>, TestError> {
    let control = client.control.as_mut().ok_or(LayerTestError::NoLayer)?;
    control.prepare(frame)?;
    control.before_present(frame);
    control.after_present(FrameOutcome::Shown);
    client.flush()
}

#[test]
fn sends_the_surface_state_of_a_frame_before_its_frame_request_and_only_once()
-> Result<(), TestError> {
    let mut client = LayerClient::new(4)?;
    let layer = client.layer(top_bar(Size::ZERO)?, KeyboardMode::Off)?;
    assert_ne!(client.flush()?, []);
    let control = client.control.as_mut().ok_or(LayerTestError::NoLayer)?;
    let token = ConfigureToken::default();
    control.receive(LayerConfigure {
        token: token.clone(),
        serial: ProtocolSerial::new(7),
    });
    let mut state = SurfaceState::default();
    state.apply(SurfaceChange::Configure(token));
    let region = vec![Rect::new(0.dp(), 0.dp(), 4.dp(), 2.dp())];
    state.apply(SurfaceChange::InputRegion(Some(region)));
    let frame = PresentFrame {
        time: FrameTime::default(),
        scaled_viewport: ScaledViewport {
            viewport: Viewport::new(Size::new(4.dp(), 2.dp()), Density::ONE),
            scale: PixelScale::SQUARE,
        },
        present_at: None,
        state: &state,
    };
    let surface = client.surface.id().protocol_id();
    let role = layer.id().protocol_id();
    let sent = present(&mut client, &frame)?;
    assert!(sent.contains(&WireMessage::new(role, ACK_CONFIGURE, &[7])));
    let order: Vec<_> = (sent.iter())
        .map(|message| (message.object, message.opcode))
        .filter(|message| {
            [
                (surface, SET_INPUT_REGION),
                (role, ACK_CONFIGURE),
                (surface, FRAME),
            ]
            .contains(message)
        })
        .collect();
    assert_eq!(
        order,
        vec![
            (surface, SET_INPUT_REGION),
            (role, ACK_CONFIGURE),
            (surface, FRAME)
        ]
    );
    let again: Vec<_> = (present(&mut client, &frame)?.into_iter())
        .map(|message| (message.object, message.opcode))
        .collect();
    assert_eq!(again, vec![(surface, SET_BUFFER_SCALE), (surface, FRAME)]);
    let control = client.control.as_mut().ok_or(LayerTestError::NoLayer)?;
    assert_eq!(control.commit_state(&state)?, CommitOutcome::Committed);
    assert_eq!(
        client.flush()?,
        vec![WireMessage::new(surface, COMMIT, &[])]
    );
    Ok(())
}

#[test]
fn acknowledges_a_layer_configure_with_the_frame_that_contains_its_token() -> Result<(), TestError>
{
    let mut client = LayerClient::new(4)?;
    let layer = client.layer(top_bar(Size::ZERO)?, KeyboardMode::Off)?;
    assert_ne!(client.flush()?, []);
    let (message, event) = translate_configure(ProtocolSerial::new(9), 0, 30);
    let token = message.token.clone();
    let configured = SurfaceEvent::Configured {
        width: None,
        height: Some(30.dp()),
        token: Some(token.clone()),
        window: None,
    };
    assert_eq!(event, configured);
    let control = client.control.as_mut().ok_or(LayerTestError::NoLayer)?;
    control.receive(message);
    let mut state = SurfaceState::default();
    state.apply(SurfaceChange::Configure(token));
    let frame = PresentFrame {
        time: FrameTime::default(),
        scaled_viewport: ScaledViewport {
            viewport: Viewport::new(Size::new(4.dp(), 30.dp()), Density::ONE),
            scale: PixelScale::SQUARE,
        },
        present_at: None,
        state: &state,
    };
    let role = layer.id().protocol_id();
    assert!(present(&mut client, &frame)?.contains(&WireMessage::new(role, ACK_CONFIGURE, &[9])));
    Ok(())
}

#[test]
fn a_layer_sends_nothing_for_a_window_geometry() -> Result<(), TestError> {
    let mut client = LayerClient::new(4)?;
    let _layer_held_by_its_control = client.layer(top_bar(Size::ZERO)?, KeyboardMode::Off)?;
    assert_ne!(client.flush()?, []);
    let mut state = SurfaceState::default();
    state.apply(SurfaceChange::WindowGeometry(Rect::new(
        8.dp(),
        8.dp(),
        40.dp(),
        20.dp(),
    )));
    let frame = PresentFrame {
        time: FrameTime::default(),
        scaled_viewport: ScaledViewport {
            viewport: Viewport::new(Size::new(56.dp(), 36.dp()), Density::ONE),
            scale: PixelScale::SQUARE,
        },
        present_at: None,
        state: &state,
    };
    let surface = client.surface.id().protocol_id();
    let sent: Vec<_> = (present(&mut client, &frame)?.into_iter())
        .map(|message| (message.object, message.opcode))
        .collect();
    assert_eq!(sent, vec![(surface, SET_BUFFER_SCALE), (surface, FRAME)]);
    Ok(())
}

#[test]
fn a_state_commit_into_a_full_socket_leaves_its_requests_queued_for_the_next_flush()
-> Result<(), TestError> {
    let mut client = LayerClient::new(4)?;
    let _layer_held_by_its_control = client.layer(top_bar(Size::ZERO)?, KeyboardMode::Off)?;
    assert_ne!(client.flush()?, []);
    let surface = client.surface.id().protocol_id();
    let padding = WireMessage::new(surface, SET_BUFFER_SCALE, &[1]);
    client.compositor.fill_requests(&padding)?;
    let control = client.control.as_mut().ok_or(LayerTestError::NoLayer)?;
    assert_eq!(
        control.commit_state(&SurfaceState::default())?,
        CommitOutcome::Committed
    );
    let (filled, queued): (Vec<_>, Vec<_>) =
        (client.compositor.drain()?.into_iter()).partition(|message| *message == padding);
    assert_ne!(filled, []);
    assert_eq!(queued, vec![WireMessage::new(surface, COMMIT, &[])]);
    Ok(())
}

#[test]
fn an_unknown_configure_token_does_not_drop_queued_valid_configures() -> Result<(), TestError> {
    let mut client = LayerClient::new(4)?;
    let layer = client.layer(top_bar(Size::ZERO)?, KeyboardMode::Off)?;
    assert_ne!(client.flush()?, []);
    let control = client.control.as_mut().ok_or(LayerTestError::NoLayer)?;
    let valid_token = ConfigureToken::default();
    control.receive(LayerConfigure {
        token: valid_token.clone(),
        serial: ProtocolSerial::new(11),
    });
    let unknown_token = ConfigureToken::default();
    let mut unknown_state = SurfaceState::default();
    unknown_state.apply(SurfaceChange::Configure(unknown_token));
    let unknown_frame = PresentFrame {
        time: FrameTime::default(),
        scaled_viewport: ScaledViewport {
            viewport: Viewport::new(Size::new(4.dp(), 30.dp()), Density::ONE),
            scale: PixelScale::SQUARE,
        },
        present_at: None,
        state: &unknown_state,
    };
    let role = layer.id().protocol_id();
    assert!(
        !present(&mut client, &unknown_frame)?.contains(&WireMessage::new(
            role,
            ACK_CONFIGURE,
            &[11]
        ))
    );

    let mut valid_state = SurfaceState::default();
    valid_state.apply(SurfaceChange::Configure(valid_token));
    let valid_frame = PresentFrame {
        state: &valid_state,
        ..unknown_frame
    };
    assert!(
        present(&mut client, &valid_frame)?.contains(&WireMessage::new(role, ACK_CONFIGURE, &[11]))
    );
    Ok(())
}

#[test]
fn sending_an_unqueued_configure_serial_emits_no_ack_configure() -> Result<(), TestError> {
    let mut client = LayerClient::new(4)?;
    let geometry = top_bar(Size::ZERO)?;
    let layer = client.layer(geometry, KeyboardMode::Off)?;
    assert_ne!(client.flush()?, []);
    let role = layer.id().protocol_id();
    let mut layer_control = LayerControl::new(layer, ProtocolLayout::new(geometry)?);

    layer_control.send(LayerRequest::AckConfigure(ProtocolSerial::new(99)));
    assert_eq!(client.flush()?, []);

    layer_control.receive_configure(LayerConfigure {
        token: ConfigureToken::default(),
        serial: ProtocolSerial::new(11),
    });
    layer_control.send(LayerRequest::AckConfigure(ProtocolSerial::new(99)));
    assert_eq!(client.flush()?, []);

    layer_control.send(LayerRequest::AckConfigure(ProtocolSerial::new(11)));
    assert_eq!(
        client.flush()?,
        vec![WireMessage::new(role, ACK_CONFIGURE, &[11])]
    );

    layer_control.send(LayerRequest::AckConfigure(ProtocolSerial::new(11)));
    assert_eq!(client.flush()?, []);
    Ok(())
}
