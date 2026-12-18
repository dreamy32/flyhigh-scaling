Texture2D<float4> source : register(t0);
RWTexture2D<float4> samples : register(u0);

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint2 src, dst;
    source.GetDimensions(src.x, src.y);
    samples.GetDimensions(dst.x, dst.y);
    if (any(id.xy >= dst)) return;
    uint2 pixel = (2 * id.xy + 1) * src / (2 * dst);
    samples[id.xy] = source.Load(int3(pixel, 0)).bgra;
}
