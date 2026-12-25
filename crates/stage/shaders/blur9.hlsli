float3 blur9(Texture2D tex, SamplerState samp, float2 uv, float2 texel) {
    float3 acc = tex.Sample(samp, uv).rgb * 4.0;
    acc += tex.Sample(samp, uv + texel * float2(-1.0, 0.0)).rgb * 2.0;
    acc += tex.Sample(samp, uv + texel * float2(1.0, 0.0)).rgb * 2.0;
    acc += tex.Sample(samp, uv + texel * float2(0.0, -1.0)).rgb * 2.0;
    acc += tex.Sample(samp, uv + texel * float2(0.0, 1.0)).rgb * 2.0;
    acc += tex.Sample(samp, uv + texel * float2(-1.0, -1.0)).rgb;
    acc += tex.Sample(samp, uv + texel * float2(1.0, -1.0)).rgb;
    acc += tex.Sample(samp, uv + texel * float2(-1.0, 1.0)).rgb;
    acc += tex.Sample(samp, uv + texel * float2(1.0, 1.0)).rgb;
    return acc / 16.0;
}
