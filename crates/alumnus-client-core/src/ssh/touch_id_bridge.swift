import CryptoKit
import Foundation
import LocalAuthentication
import Security

private let statusOk: Int32 = 0
private let statusUnavailable: Int32 = 1
private let statusCancelled: Int32 = 2
private let statusInvalidData: Int32 = 3
private let statusFailed: Int32 = 4

private let maxBlobSize = 65_536
private let p256PublicKeySize = 65
private let p256SignatureSize = 64

private final class AuthResultBox: @unchecked Sendable {
    var succeeded = false
    var error: Error?
}

private func utf8String(_ ptr: UnsafePointer<UInt8>?, _ len: UInt, fallback: String) -> String {
    guard let ptr, let count = Int(exactly: len), count > 0 else {
        return fallback
    }
    let buffer = UnsafeBufferPointer(start: ptr, count: count)
    let text = String(decoding: buffer, as: UTF8.self)
    return text.isEmpty ? fallback : text
}

private func isCancelled(_ error: NSError) -> Bool {
    if error.domain == LAError.errorDomain {
        switch error.code {
        case LAError.userCancel.rawValue,
            LAError.appCancel.rawValue,
            LAError.systemCancel.rawValue:
            return true
        default:
            break
        }
    }
    if error.domain == NSOSStatusErrorDomain && error.code == Int(errSecUserCanceled) {
        return true
    }
    if error.domain == NSCocoaErrorDomain && error.code == NSUserCancelledError {
        return true
    }
    if let underlying = error.userInfo[NSUnderlyingErrorKey] as? NSError {
        return isCancelled(underlying)
    }
    return false
}

private func isUnavailable(_ error: NSError) -> Bool {
    if error.domain == LAError.errorDomain {
        switch error.code {
        case LAError.biometryNotAvailable.rawValue,
            LAError.biometryNotEnrolled.rawValue,
            LAError.passcodeNotSet.rawValue:
            return true
        default:
            break
        }
    }
    if error.domain == NSOSStatusErrorDomain {
        switch OSStatus(error.code) {
        case errSecNotAvailable, errSecUnimplemented:
            return true
        default:
            break
        }
    }
    if let underlying = error.userInfo[NSUnderlyingErrorKey] as? NSError {
        return isUnavailable(underlying)
    }
    return false
}

private func classifyError(_ error: Error) -> Int32 {
    if let cryptoError = error as? CryptoKitError {
        switch cryptoError {
        case .incorrectKeySize, .incorrectParameterSize:
            return statusInvalidData
        default:
            break
        }
    }
    let nsError = error as NSError
    if isCancelled(nsError) {
        return statusCancelled
    }
    if isUnavailable(nsError) {
        return statusUnavailable
    }
    if nsError.domain == NSOSStatusErrorDomain {
        let status = OSStatus(nsError.code)
        if status == errSecParam || status == errSecDecode {
            return statusInvalidData
        }
    }
    return statusFailed
}

private func evaluateUserPresence(_ context: LAContext, reason: String) -> Int32 {
    var policyError: NSError?
    guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: &policyError) else {
        if let policyError {
            return classifyError(policyError)
        }
        return statusUnavailable
    }

    let semaphore = DispatchSemaphore(value: 0)
    let result = AuthResultBox()
    context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason) { success, error in
        result.succeeded = success
        result.error = error
        semaphore.signal()
    }
    semaphore.wait()

    if result.succeeded {
        return statusOk
    }
    if let error = result.error {
        return classifyError(error)
    }
    return statusCancelled
}

@_cdecl("alumnus_touch_id_generate")
public func alumnus_touch_id_generate(
    reasonPtr: UnsafePointer<UInt8>?,
    reasonLen: UInt,
    outPublicKey: UnsafeMutablePointer<UInt8>?,
    outPublicKeyCap: UInt,
    outBlob: UnsafeMutablePointer<UInt8>?,
    outBlobCap: UInt,
    outBlobLen: UnsafeMutablePointer<UInt>?
) -> Int32 {
    guard
        let outPublicKey,
        let pubCap = Int(exactly: outPublicKeyCap),
        pubCap >= p256PublicKeySize,
        let outBlob,
        let blobCap = Int(exactly: outBlobCap),
        blobCap > 0,
        let outBlobLen
    else {
        return statusInvalidData
    }

    guard SecureEnclave.isAvailable else {
        return statusUnavailable
    }

    let reason = utf8String(reasonPtr, reasonLen, fallback: "create an SSH key with Touch ID")
    let context = LAContext()
    // Confirm user presence before generating so cancellation aborts before saving a key.
    let presence = evaluateUserPresence(context, reason: reason)
    if presence != statusOk {
        return presence
    }

    var accessError: Unmanaged<CFError>?
    guard
        let accessControl = SecAccessControlCreateWithFlags(
            kCFAllocatorDefault,
            kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
            [.privateKeyUsage, .userPresence],
            &accessError
        )
    else {
        if let cfError = accessError?.takeRetainedValue() {
            return classifyError(cfError as Error)
        }
        return statusFailed
    }

    do {
        let privateKey = try SecureEnclave.P256.Signing.PrivateKey(
            compactRepresentable: false,
            accessControl: accessControl,
            authenticationContext: context
        )
        let publicKey = privateKey.publicKey.x963Representation
        let blob = privateKey.dataRepresentation
        guard publicKey.count == p256PublicKeySize, !blob.isEmpty, blob.count <= blobCap else {
            return statusInvalidData
        }
        publicKey.copyBytes(to: outPublicKey, count: p256PublicKeySize)
        blob.copyBytes(to: outBlob, count: blob.count)
        outBlobLen.pointee = UInt(blob.count)
        return statusOk
    } catch {
        return classifyError(error)
    }
}

@_cdecl("alumnus_touch_id_sign")
public func alumnus_touch_id_sign(
    blobPtr: UnsafePointer<UInt8>?,
    blobLen: UInt,
    messagePtr: UnsafePointer<UInt8>?,
    messageLen: UInt,
    reasonPtr: UnsafePointer<UInt8>?,
    reasonLen: UInt,
    outSignature: UnsafeMutablePointer<UInt8>?,
    outSignatureCap: UInt
) -> Int32 {
    guard
        let blobPtr,
        let blobCount = Int(exactly: blobLen),
        blobCount > 0,
        blobCount <= maxBlobSize,
        let messageCount = Int(exactly: messageLen),
        messageCount == 0 || messagePtr != nil,
        let outSignature,
        let sigCap = Int(exactly: outSignatureCap),
        sigCap >= p256SignatureSize
    else {
        return statusInvalidData
    }

    guard SecureEnclave.isAvailable else {
        return statusUnavailable
    }

    let reason = utf8String(
        reasonPtr,
        reasonLen,
        fallback: "authenticate an SSH connection with Touch ID"
    )
    let context = LAContext()
    let presence = evaluateUserPresence(context, reason: reason)
    if presence != statusOk {
        return presence
    }

    let blob = Data(bytes: blobPtr, count: blobCount)
    let message = messageCount > 0 ? Data(bytes: messagePtr!, count: messageCount) : Data()

    do {
        let privateKey = try SecureEnclave.P256.Signing.PrivateKey(
            dataRepresentation: blob,
            authenticationContext: context
        )
        let signature = try privateKey.signature(for: message)
        let raw = signature.rawRepresentation
        guard raw.count == p256SignatureSize else {
            return statusInvalidData
        }
        raw.copyBytes(to: outSignature, count: p256SignatureSize)
        return statusOk
    } catch {
        return classifyError(error)
    }
}
