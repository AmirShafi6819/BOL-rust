//! Integration tests for Bedrock protocol `766` world, actor, and gameplay/UI packets.

use bol_protocol::{
    Animate, ContainerClose, ContainerOpen, LevelEvent, ModalFormRequest, ModalFormResponse,
    MoveActorAbsolute, MovePlayer, MovePlayerMode, PlaySound, PlayerAction, ProtocolError,
    RemoveActor, SetActorMotion, SetTime, SetTitle, SpawnParticleEffect, StopSound, TextPacket,
    TextType, ToastRequest, UBlockPos, UpdateBlock, animate_action, move_actor_flag, player_action,
    update_block_flag,
};

#[test]
fn world_events_round_trip() {
    let time = SetTime { time: 18_500 };
    assert_eq!(SetTime::decode(&time.encode()).unwrap(), time);

    let ub = UpdateBlock {
        position: UBlockPos::new(-12, -64, 345),
        new_block_runtime_id: 42,
        flags: update_block_flag::NEIGHBOURS | update_block_flag::NETWORK,
        layer: 1,
    };
    let decoded_ub = UpdateBlock::decode(&ub.encode()).unwrap();
    assert_eq!(decoded_ub, ub);
    assert_eq!(decoded_ub.position.y, -64);

    let ev = LevelEvent {
        event_type: 0x4000 | 12,
        position: [1.5, -20.25, 9.75],
        event_data: -7,
    };
    assert_eq!(LevelEvent::decode(&ev.encode()).unwrap(), ev);

    let snd = PlaySound {
        sound_name: "random.pop".to_owned(),
        scaled_position: PlaySound::scale_position([10.5, 64.25, -3.125]),
        volume: 0.8,
        pitch: 1.25,
    };
    let decoded_snd = PlaySound::decode(&snd.encode().unwrap()).unwrap();
    assert_eq!(decoded_snd, snd);
    assert_eq!(decoded_snd.world_position(), [10.5, 64.25, -3.125]);

    let stop = StopSound {
        sound_name: "music.menu".to_owned(),
        stop_all: false,
        stop_music_legacy: true,
    };
    assert_eq!(StopSound::decode(&stop.encode().unwrap()).unwrap(), stop);

    let p_none = SpawnParticleEffect {
        dimension: 0,
        entity_unique_id: -1,
        position: [0.0, 70.0, 0.0],
        particle_name: "minecraft:basic_flame_particle".to_owned(),
        molang_variables_json: None,
    };
    assert_eq!(
        SpawnParticleEffect::decode(&p_none.encode().unwrap()).unwrap(),
        p_none
    );

    let p_some = SpawnParticleEffect {
        molang_variables_json: Some("{\"variable.size\":1.5}".to_owned()),
        ..p_none
    };
    assert_eq!(
        SpawnParticleEffect::decode(&p_some.encode().unwrap()).unwrap(),
        p_some
    );
}

#[test]
fn actor_packets_round_trip() {
    let rem = RemoveActor {
        entity_unique_id: -123_456,
    };
    assert_eq!(RemoveActor::decode(&rem.encode()).unwrap(), rem);

    let mv = MoveActorAbsolute {
        entity_runtime_id: 99,
        flags: move_actor_flag::ON_GROUND | move_actor_flag::TELEPORT,
        position: [-5.25, 63.0, 128.5],
        pitch_byte: MoveActorAbsolute::degrees_to_byte(90.0),
        yaw_byte: MoveActorAbsolute::degrees_to_byte(180.0),
        head_yaw_byte: MoveActorAbsolute::degrees_to_byte(270.0),
    };
    assert_eq!(MoveActorAbsolute::decode(&mv.encode()).unwrap(), mv);
    assert!((MoveActorAbsolute::byte_to_degrees(mv.yaw_byte) - 180.0).abs() < 2.0);

    let motion = SetActorMotion {
        entity_runtime_id: 99,
        velocity: [0.1, 0.42, -0.3],
        tick: 1200,
    };
    assert_eq!(SetActorMotion::decode(&motion.encode()).unwrap(), motion);

    let swing = Animate {
        action_type: animate_action::SWING_ARM,
        entity_runtime_id: 7,
        boat_rowing_time: None,
    };
    assert_eq!(Animate::decode(&swing.encode()).unwrap(), swing);

    let row = Animate {
        action_type: animate_action::ROW_RIGHT,
        entity_runtime_id: 8,
        boat_rowing_time: Some(2.75),
    };
    assert_eq!(Animate::decode(&row.encode()).unwrap(), row);
}

#[test]
fn gameplay_ui_packets_round_trip() {
    // Text: Chat branch (source_name + message)
    let chat = TextPacket {
        text_type: TextType::Chat,
        needs_translation: false,
        source_name: "Alex".to_owned(),
        message: "hello".to_owned(),
        parameters: Vec::new(),
        xuid: "2535".to_owned(),
        platform_chat_id: "pc1".to_owned(),
        filtered_message: "hello".to_owned(),
    };
    assert_eq!(TextPacket::decode(&chat.encode().unwrap()).unwrap(), chat);

    // Text: Raw branch (message only)
    let raw = TextPacket {
        text_type: TextType::Raw,
        source_name: String::new(),
        ..chat.clone()
    };
    assert_eq!(TextPacket::decode(&raw.encode().unwrap()).unwrap(), raw);

    // Text: Translation branch (message + parameters)
    let tr = TextPacket {
        text_type: TextType::Translation,
        needs_translation: true,
        source_name: String::new(),
        message: "multiplayer.player.joined".to_owned(),
        parameters: vec!["Alex".to_owned()],
        ..chat
    };
    assert_eq!(TextPacket::decode(&tr.encode().unwrap()).unwrap(), tr);

    // MovePlayer: Normal vs Teleport
    let normal = MovePlayer {
        entity_runtime_id: 1,
        position: [0.0, 64.0, 0.0],
        pitch: 12.5,
        yaw: -45.0,
        head_yaw: -45.0,
        mode: MovePlayerMode::Normal,
        on_ground: true,
        ridden_entity_runtime_id: 0,
        teleport_cause: 0,
        teleport_source_entity_type: 0,
        tick: 50,
    };
    assert_eq!(MovePlayer::decode(&normal.encode()).unwrap(), normal);

    let tp = MovePlayer {
        mode: MovePlayerMode::Teleport,
        teleport_cause: 3,
        teleport_source_entity_type: 1,
        ..normal
    };
    assert_eq!(MovePlayer::decode(&tp.encode()).unwrap(), tp);

    let act = PlayerAction {
        entity_runtime_id: 1,
        action_type: player_action::START_BREAK,
        block_position: UBlockPos::new(10, -5, 20),
        result_position: UBlockPos::new(10, -5, 20),
        block_face: 1,
    };
    assert_eq!(PlayerAction::decode(&act.encode()).unwrap(), act);

    let open = ContainerOpen {
        window_id: 3,
        container_type: 0,
        container_position: UBlockPos::new(4, 65, -2),
        container_entity_unique_id: -1,
    };
    assert_eq!(ContainerOpen::decode(&open.encode()).unwrap(), open);

    let close = ContainerClose {
        window_id: 3,
        container_type: 0xF7,
        server_side: false,
    };
    assert_eq!(ContainerClose::decode(&close.encode()).unwrap(), close);

    let title = SetTitle {
        action_type: 2,
        text: "Welcome".to_owned(),
        fade_in_duration: 10,
        remain_duration: 70,
        fade_out_duration: 20,
        xuid: String::new(),
        platform_online_id: String::new(),
        filtered_message: String::new(),
    };
    assert_eq!(SetTitle::decode(&title.encode().unwrap()).unwrap(), title);

    let req = ModalFormRequest {
        form_id: 42,
        form_data: "{\"type\":\"form\",\"title\":\"Menu\"}".to_owned(),
    };
    assert_eq!(
        ModalFormRequest::decode(&req.encode().unwrap()).unwrap(),
        req
    );

    let resp = ModalFormResponse {
        form_id: 42,
        response_data: Some("0".to_owned()),
        cancel_reason: None,
    };
    assert_eq!(
        ModalFormResponse::decode(&resp.encode().unwrap()).unwrap(),
        resp
    );

    let resp_cancel = ModalFormResponse {
        form_id: 42,
        response_data: None,
        cancel_reason: Some(0),
    };
    assert_eq!(
        ModalFormResponse::decode(&resp_cancel.encode().unwrap()).unwrap(),
        resp_cancel
    );

    let toast = ToastRequest {
        title: "Notice".to_owned(),
        message: "Connected".to_owned(),
    };
    assert_eq!(
        ToastRequest::decode(&toast.encode().unwrap()).unwrap(),
        toast
    );
}

#[test]
fn rejects_wrong_ids_and_invalid_enums() {
    let time_bytes = SetTime { time: 0 }.encode();
    assert!(matches!(
        RemoveActor::decode(&time_bytes),
        Err(ProtocolError::UnexpectedPacketId { .. })
    ));

    // Invalid TextType byte (99)
    let mut bad_text = TextPacket {
        text_type: TextType::Raw,
        needs_translation: false,
        source_name: String::new(),
        message: "x".to_owned(),
        parameters: Vec::new(),
        xuid: String::new(),
        platform_chat_id: String::new(),
        filtered_message: String::new(),
    }
    .encode()
    .unwrap();
    bad_text[1] = 99;
    assert!(matches!(
        TextPacket::decode(&bad_text),
        Err(ProtocolError::UnknownTextType(99))
    ));

    // Invalid MovePlayerMode byte
    assert!(matches!(
        MovePlayerMode::try_from(9),
        Err(ProtocolError::UnknownMoveMode(9))
    ));

    // Truncated packet
    assert!(MovePlayer::decode(&[0x13, 0x01]).is_err());
}

#[test]
fn review_hardening_and_golden_wire_bytes() {
    // ByteFloat wraps cleanly near 360° and handles non-finite input.
    assert_eq!(MoveActorAbsolute::degrees_to_byte(359.9), 0);
    assert_eq!(MoveActorAbsolute::degrees_to_byte(-0.1), 0);
    assert_eq!(MoveActorAbsolute::degrees_to_byte(f32::NAN), 0);

    // PlaySound rounds to nearest 1/8 block.
    assert_eq!(
        PlaySound::scale_position([0.12, -0.12, 0.0]),
        UBlockPos::new(1, -1, 0)
    );

    // Golden wire bytes: SetTime(time = -1) => header 0x0A, ZigZag(-1) = 1.
    assert_eq!(SetTime { time: -1 }.encode(), vec![0x0A, 0x01]);

    // Trailing byte rejected.
    assert!(matches!(
        SetTime::decode(&[0x0A, 0x01, 0xFF]),
        Err(ProtocolError::InvalidPacketPayload(_))
    ));

    // Golden wire bytes: ContainerClose(window=3, type=0xF7, server_side=false).
    assert_eq!(
        ContainerClose {
            window_id: 3,
            container_type: 0xF7,
            server_side: false,
        }
        .encode(),
        vec![0x2F, 0x03, 0xF7, 0x00]
    );

    // Golden wire bytes: Animate(SWING_ARM=1 -> ZigZag 2, runtime_id=7, no boat_rowing_time).
    assert_eq!(
        Animate {
            action_type: animate_action::SWING_ARM,
            entity_runtime_id: 7,
            boat_rowing_time: None,
        }
        .encode(),
        vec![0x2C, 0x02, 0x07]
    );

    // Non-finite float rejected in LevelEvent.
    let mut bad_ev = LevelEvent {
        event_type: 1000,
        position: [0.0, 0.0, 0.0],
        event_data: 0,
    }
    .encode();
    let nan_bytes = f32::NAN.to_le_bytes();
    bad_ev[3..7].copy_from_slice(&nan_bytes);
    assert!(matches!(
        LevelEvent::decode(&bad_ev),
        Err(ProtocolError::InvalidPacketPayload(_))
    ));

    // Oversized PlaySound identifier rejected on encode.
    let bad_snd = PlaySound {
        sound_name: "a".repeat(600),
        scaled_position: UBlockPos::new(0, 0, 0),
        volume: 1.0,
        pitch: 1.0,
    };
    assert!(matches!(
        bad_snd.encode(),
        Err(ProtocolError::InvalidPacketPayload(_))
    ));

    // Oversized TextPacket parameter count rejected on encode.
    let bad_text = TextPacket {
        text_type: TextType::Translation,
        needs_translation: true,
        source_name: String::new(),
        message: "m".to_owned(),
        parameters: vec!["p".to_owned(); 65],
        xuid: String::new(),
        platform_chat_id: String::new(),
        filtered_message: String::new(),
    };
    assert!(matches!(
        bad_text.encode(),
        Err(ProtocolError::InvalidPacketPayload(_))
    ));
}

#[test]
fn sound_rejects_nonfinite_playback_values() {
    let mut sound = PlaySound {
        sound_name: "example".into(),
        scaled_position: UBlockPos::new(0, 0, 0),
        volume: 1.,
        pitch: f32::INFINITY,
    };
    assert!(sound.encode().is_err());
    sound.pitch = 1.;
    sound.volume = f32::NAN;
    assert!(sound.encode().is_err());
}

#[test]
fn particles_reject_nonfinite_coordinates_in_each_dimension() {
    for dimension in 0..=2 {
        let mut event = SpawnParticleEffect {
            dimension,
            entity_unique_id: -1,
            position: [0.; 3],
            particle_name: "example".into(),
            molang_variables_json: None,
        };
        assert_eq!(
            SpawnParticleEffect::decode(&event.encode().unwrap()).unwrap(),
            event
        );
        event.position[usize::from(dimension)] = f32::NEG_INFINITY;
        assert!(event.encode().is_err());
    }
}
