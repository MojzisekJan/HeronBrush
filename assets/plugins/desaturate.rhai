// Turn the painted colours on the selection to greyscale.
//
// A solid colour becomes its luminance (0.299 R + 0.587 G + 0.114 B); every gradient stop
// does the same. Opacity, angle and endpoints stay unchanged. A face with no painted colour is left
// alone. Run with:
//
//   heron-brush --run-script assets/plugins/desaturate.rhai coloured.map grey.map

fn grey(rgb) {
    let l = (0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2]).to_int();
    [l, l, l, rgb[3]]
}

let painted = 0;
for b in selection() {
    for f in range(0, face_count(b)) {
        let c = face_color(b, f);
        if c == () { continue; }
        if c[0] == "grad" {
            set_face_color(b, f, ["grad", grey(c[1]), grey(c[2]), c[3]]);
        } else if c[0] == "linear" || c[0] == "radial" {
            let stops = [];
            for stop in c[1] {
                stops.push([stop[0], grey(stop[1])]);
            }
            c[1] = stops;
            set_face_color(b, f, c);
        } else {
            set_face_color(b, f, grey(c));
        }
        painted += 1;
    }
}
say("desaturated " + painted + " faces");
