"""Top views of solids: which one is on top at each spot, and how high."""
import numpy as np


def raster(meshes, wide, tall, cell):
    """(height, index of the top mesh or -1), rows from Y 0 up. meshes: trimesh objects, looked at from above."""
    shape = int(round(tall / cell)), int(round(wide / cell))
    high, top = np.full(shape, -np.inf), np.full(shape, -1)
    X, Y = np.meshgrid(*((np.arange(n) + .5) * cell for n in shape[::-1]))
    for n, mesh in enumerate(meshes):
        for a, b, c in mesh.triangles[mesh.face_normals[:, 2] > .001]:
            d = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1])
            if abs(d) < 1e-9:
                continue
            i0, i1 = (np.clip(int(v), 0, shape[1]) for v in (min(a[0], b[0], c[0]) / cell - 1, max(a[0], b[0], c[0]) / cell + 2))
            j0, j1 = (np.clip(int(v), 0, shape[0]) for v in (min(a[1], b[1], c[1]) / cell - 1, max(a[1], b[1], c[1]) / cell + 2))
            x, y = X[j0:j1, i0:i1], Y[j0:j1, i0:i1]
            u = ((b[1] - c[1]) * (x - c[0]) + (c[0] - b[0]) * (y - c[1])) / d
            v = ((c[1] - a[1]) * (x - c[0]) + (a[0] - c[0]) * (y - c[1])) / d
            z = u * a[2] + v * b[2] + (1 - u - v) * c[2]
            on = (u >= -1e-6) & (v >= -1e-6) & (u + v <= 1 + 1e-6) & (z > high[j0:j1, i0:i1])
            high[j0:j1, i0:i1][on], top[j0:j1, i0:i1][on] = z[on], n
    return high, top
