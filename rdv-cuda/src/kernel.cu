// Batch BLAKE3 for rdv chunk IDs. One block of threads hashes one message.
// Rebuild kernel.ptx with scripts/build-ptx.py after any change.
//
// Messages start on 64-byte boundaries and the host pads each to a multiple of 64 bytes
// with zeros, so a leaf always loads whole blocks.
typedef unsigned int u32;
typedef unsigned long long u64;

struct Span {
    u64 offset; // of the message in `data`
    u32 length; // in bytes, without padding
    u32 node;   // index of this message's first chaining value in both node buffers
};

enum { CHUNK_START = 1, CHUNK_END = 2, PARENT = 4, ROOT = 8 };
enum { LEAF = 1024, BLOCK = 64 };

static __device__ __forceinline__ u32 rotr(u32 x, u32 n) { return (x >> n) | (x << (32 - n)); }

#define G(a, b, c, d, x, y)                                                                        \
    a += b + x; d = rotr(d ^ a, 16); c += d; b = rotr(b ^ c, 12);                                  \
    a += b + y; d = rotr(d ^ a, 8);  c += d; b = rotr(b ^ c, 7);
#define ROUND(s0, s1, s2, s3, s4, s5, s6, s7, s8, s9, s10, s11, s12, s13, s14, s15)                \
    G(v0, v4, v8, v12, m[s0], m[s1])                                                               \
    G(v1, v5, v9, v13, m[s2], m[s3])                                                               \
    G(v2, v6, v10, v14, m[s4], m[s5])                                                              \
    G(v3, v7, v11, v15, m[s6], m[s7])                                                              \
    G(v0, v5, v10, v15, m[s8], m[s9])                                                              \
    G(v1, v6, v11, v12, m[s10], m[s11])                                                            \
    G(v2, v7, v8, v13, m[s12], m[s13])                                                             \
    G(v3, v4, v9, v14, m[s14], m[s15])

static __device__ __forceinline__ void start(u32 cv[8]) {
    cv[0] = 0x6A09E667; cv[1] = 0xBB67AE85; cv[2] = 0x3C6EF372; cv[3] = 0xA54FF53A;
    cv[4] = 0x510E527F; cv[5] = 0x9B05688C; cv[6] = 0x1F83D9AB; cv[7] = 0x5BE0CD19;
}

// The message counter stays below 2^32 because a chunk holds at most a few MiB.
static __device__ void compress(u32 cv[8], const u32 m[16], u32 counter, u32 length, u32 flags) {
    u32 v0 = cv[0], v1 = cv[1], v2 = cv[2], v3 = cv[3];
    u32 v4 = cv[4], v5 = cv[5], v6 = cv[6], v7 = cv[7];
    u32 v8 = 0x6A09E667, v9 = 0xBB67AE85, v10 = 0x3C6EF372, v11 = 0xA54FF53A;
    u32 v12 = counter, v13 = 0, v14 = length, v15 = flags;
    ROUND(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15)
    ROUND(2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8)
    ROUND(3, 4, 10, 12, 13, 2, 7, 14, 6, 5, 9, 0, 11, 15, 8, 1)
    ROUND(10, 7, 12, 9, 14, 3, 13, 15, 4, 0, 11, 2, 5, 8, 1, 6)
    ROUND(12, 13, 9, 11, 15, 10, 14, 8, 7, 2, 5, 3, 0, 1, 6, 4)
    ROUND(9, 14, 11, 5, 8, 12, 15, 1, 13, 3, 0, 10, 2, 6, 4, 7)
    ROUND(11, 15, 5, 0, 1, 9, 8, 6, 14, 10, 2, 12, 3, 4, 7, 13)
    cv[0] = v0 ^ v8;  cv[1] = v1 ^ v9;  cv[2] = v2 ^ v10; cv[3] = v3 ^ v11;
    cv[4] = v4 ^ v12; cv[5] = v5 ^ v13; cv[6] = v6 ^ v14; cv[7] = v7 ^ v15;
}

static __device__ __forceinline__ void put(u32 *to, const u32 cv[8]) {
    for (int k = 0; k < 8; k++) to[k] = cv[k];
}

static __device__ __forceinline__ void join(u32 *to, const u32 *children, u32 flags) {
    u32 cv[8], m[16];
    for (int k = 0; k < 16; k++) m[k] = children[k];
    start(cv);
    compress(cv, m, 0, BLOCK, PARENT | flags);
    put(to, cv);
}

extern "C" __global__ void rdv_blake3(const u32 *data, const Span *spans, u32 *nodes_a,
                                       u32 *nodes_b, u32 *digests) {
    const Span span = spans[blockIdx.x];
    const u32 *message = data + span.offset / 4;
    u32 *from = nodes_a + (u64)span.node * 8, *to = nodes_b + (u64)span.node * 8;
    u32 *digest = digests + (u64)blockIdx.x * 8;
    u32 count = span.length <= LEAF ? 1 : (span.length + LEAF - 1) / LEAF;
    const u32 only = count == 1 ? ROOT : 0;

    for (u32 i = threadIdx.x; i < count; i += blockDim.x) {
        const u32 length = min(span.length - i * LEAF, (u32)LEAF);
        const u32 blocks = length <= BLOCK ? 1 : (length + BLOCK - 1) / BLOCK;
        const u32 *words = message + (u64)i * (LEAF / 4);
        u32 cv[8], m[16];
        start(cv);
        for (u32 b = 0; b < blocks; b++) {
            for (int k = 0; k < 16; k++) m[k] = words[b * 16 + k];
            const bool last = b + 1 == blocks;
            compress(cv, m, i, last ? length - b * BLOCK : (u32)BLOCK,
                     (b == 0 ? CHUNK_START : 0) | (last ? CHUNK_END | only : 0));
        }
        put(from + i * 8, cv);
    }
    __syncthreads();

    // Joining neighbours level by level and carrying an odd last node up gives BLAKE3's tree.
    while (count > 2) {
        for (u32 i = threadIdx.x; i < count / 2; i += blockDim.x) join(to + i * 8, from + i * 16, 0);
        if (count % 2 == 1 && threadIdx.x == 0) put(to + count / 2 * 8, from + (count - 1) * 8);
        __syncthreads();
        count = (count + 1) / 2;
        u32 *swap = from;
        from = to;
        to = swap;
    }
    if (threadIdx.x == 0) {
        if (count == 2) join(digest, from, ROOT);
        else put(digest, from);
    }
}
