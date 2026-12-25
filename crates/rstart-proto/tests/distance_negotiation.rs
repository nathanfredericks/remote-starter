use rstart_proto::Packet;

#[test]
fn capability_frames_are_empty_and_strict() {
    for (tag, packet) in [(20, Packet::DistanceProbe), (21, Packet::DistanceSupported)] {
        let mut bytes = [0; 6];
        assert_eq!(packet.encode(&mut bytes).unwrap(), 5);
        assert_eq!(bytes[2..5], [tag, 0, 0]);
        assert_eq!(Packet::decode(&bytes[..5]).unwrap(), packet);
        assert!(Packet::decode(&bytes).is_err());
        bytes[3] = 1;
        assert!(Packet::decode(&bytes).is_err());
        bytes[2] = 255;
        assert!(Packet::decode(&bytes).is_err());
        let ack = Packet::TripAck { trip_id: 42 };
        let mut frame = [0; 9];
        ack.encode(&mut frame).unwrap();
        assert_eq!(Packet::decode(&frame).unwrap(), ack);
    }
}
