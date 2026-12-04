use ipc_filter_farm::{apply, Filter::*};

#[test]
fn gray_rounds_to_nearest() {
    let mut out = [0; 3];
    apply(Gray, &[100, 150, 200], &mut out, 1, 1).unwrap();
    assert_eq!(out, [141; 3]);
}

#[test]
fn borders_replicate_and_edges_saturate() {
    let input = [0, 0, 0, 255, 255, 255];
    let mut out = [0; 6];
    apply(Blur, &input, &mut out, 2, 1).unwrap();
    assert_eq!(out, [85, 85, 85, 170, 170, 170]);
    apply(Edge, &input, &mut out, 2, 1).unwrap();
    assert_eq!(out, [255; 6]);
    apply(Edge, &[123; 6], &mut out, 1, 2).unwrap();
    assert_eq!(out, [0; 6]);
}

#[test]
fn rejects_bad_lengths_and_overflow() {
    assert!(apply(Gray, &[], &mut [], 0, 0).is_err());
    assert!(apply(Blur, &[0; 3], &mut [0; 2], 1, 1).is_err());
    assert!(apply(Edge, &[0; 3], &mut [0; 3], usize::MAX, 2).is_err());
}

#[test]
fn controlled_checks_lengths_and_overflow() {
    use ipc_filter_farm::controlled;
    for filter in [Gray, Blur, Edge] {
        assert!(controlled(filter, &[0; 3], &mut [0; 2], 1, 1).is_err());
        assert!(controlled(filter, &[0; 3], &mut [0; 3], usize::MAX, 2).is_err());
        assert!(controlled(filter, &[], &mut [], 0, 1).is_err());
    }
}
