---
title: "Khắc phục sự cố"
description: "Chẩn đoán trình thực thi không khả dụng, mô hình bị thiếu, hàng đợi bị kẹt, vấn đề xác thực và kết quả chưa chắc chắn mà không lặp lại công việc."
---

Bắt đầu từ trình thực thi đã chọn, không chỉ từ trình duyệt. Hầu hết thao tác đều có cả ngữ cảnh bộ điều khiển lẫn máy thực thi. Hãy ghi lại bản sửa đổi Garcon, máy đích, thao tác và lỗi đã loại bỏ thông tin nhạy cảm trước khi thay đổi cấu hình.

## Local không khả dụng {#local-is-unavailable}

Kiểm tra `--without-local-executor` hoặc `GARCON_LOCAL_EXECUTOR` bị tắt. Nếu khởi động báo thiếu trình thực thi, hãy khôi phục `garcon-executor` khớp nằm cạnh bộ điều khiển hoặc truyền đường dẫn tuyệt đối của nó bằng `--executor-binary`. Bộ điều khiển không tìm Local trong `PATH`.

## Một trình thực thi không khả dụng {#an-executor-is-unavailable}

Xác nhận tiến trình worker đang chạy và khớp bản sửa đổi của bộ điều khiển. Kiểm tra chiều kết nối đã cấu hình, URL truy cập được, chứng chỉ TLS và bí mật chung riêng tư. Không được dán URL chứa bí mật vào nhật ký công khai hay báo cáo sự cố.

Với worker chủ động kết nối ra ngoài, `GARCON_CONTROLLER_URL` phải chứa mô tả kết nối đầy đủ. Đối số `--connect` cũ bị từ chối. Với listener, hãy cấu hình cả hai tệp TLS, hoặc dùng rõ `--no-tls` chỉ trên backend được bảo vệ. Tệp chứng chỉ đã gia hạn cần khởi động lại.

Đặt `EXECUTOR_ID` thành UUID của worker và chạy kiểm tra độ sẵn sàng có giới hạn:

```sh
garcon-cli --runtime controller executor wait "$EXECUTOR_ID" --ready --timeout 60
```

Một trình thực thi ngoại tuyến không bao giờ tự động chuyển về Local. Đừng đổi đích chỉ để che giấu lỗi kết nối nếu công việc phải chạy trên máy gốc.

## Cuộc trò chuyện hoạt động nhưng Tệp hoặc Git thì không {#chats-work-but-files-or-git-do-not}

Kiểm tra trạng thái kết nối bulk riêng với liên kết chính. Proxy phải hỗ trợ hai lần nâng cấp WebSocket đồng thời tới endpoint đã cấu hình. Các thao tác phụ thuộc vào kết nối bulk chờ trong thời hạn của chúng và thất bại rõ ràng; chúng không chuyển tuyến sang Local hay kênh chính.

Đồng thời kiểm tra thư mục dự án, quyền sở hữu, tính khả dụng của công cụ và thông tin xác thực trên trình thực thi. Một đường dẫn trên máy chủ nằm ngoài điểm gắn của container sẽ không khả dụng bên trong container đó.

## Một mô hình hoặc nhà cung cấp bị thiếu {#a-model-or-provider-is-missing}

Kiểm tra bản cài đặt CLI và đăng nhập gốc trên máy đã chọn. **Tác nhân khác** hiển thị trạng thái và lệnh đăng nhập, không phải công tắc bật/tắt. Với hồ sơ tùy chỉnh, hãy xác minh việc gán trình thực thi được chỉ định rõ, giao thức endpoint và danh sách mô hình đã lưu. Việc khám phá và kiểm tra cần một trình thực thi sẵn sàng; chỉ sửa cấu hình khi ngoại tuyến không kiểm chứng được khả năng kết nối.

`localhost` nghĩa là máy thực hiện yêu cầu. Trong Docker, nó nghĩa là container, không phải máy chủ. Một endpoint Ollama truy cập được từ trình duyệt vẫn có thể không truy cập được từ trình thực thi. Xem [Mô hình cục bộ](/vi/local-models/).

## Hàng đợi ngừng tiến triển {#a-queue-stopped-advancing}

Kiểm tra lý do tạm dừng hàng đợi, phê duyệt hoặc câu hỏi có cấu trúc đang chờ, độ sẵn sàng của trình thực thi và kết quả lượt cuối. Tạm dừng thủ công, lượt thất bại và sự chưa chắc chắn về hoàn tất là những tình trạng khác nhau. Hãy sửa nguyên nhân, xem lại các prompt trong hàng đợi và tiếp tục một cách có chủ đích. Đừng bỏ qua một quyết định an toàn chỉ để hàng đợi chạy.

## Một quy trình không khởi động được {#a-workflow-will-not-start}

Kiểm tra trình thực thi đã chọn đã sẵn sàng và thư mục dự án tồn tại ở đó. Chọn **Lưu và chạy** để bắt đầu một bản nháp từ một bản sửa đổi đã lưu mới.

## Một yêu cầu Script bị từ chối {#a-script-request-is-refused}

Mở **Cài đặt > Máy chủ > Trình thực thi**, chọn **Quyền** của trình thực thi và kiểm tra quy tắc cho thao tác đó. Một dòng Script bị từ chối trong cuộc trò chuyện liên kết tới các quyền đó. **Từ chối** là cuối cùng. **Hỏi** chờ một người trả lời trong cuộc trò chuyện, và một lượt không có người trông coi không thể làm vậy. Một yêu cầu nêu tên một cuộc trò chuyện hoặc trình thực thi trên máy khác cần phạm vi rộng hơn trong mục **Script được làm việc ở đâu?**. Một lệnh cũ dùng cùng quy tắc với hàm Script của nó.

## Kết quả chưa chắc chắn {#a-result-is-unknown}

Mất kết nối hoặc mất phản hồi có thể xảy ra sau khi thao tác đã thành công. Hãy kiểm tra trạng thái cuộc trò chuyện hiện tại, bản ghi hội thoại, trạng thái Git hoặc cấu hình trình thực thi trước khi lặp lại một thao tác thay đổi. Hãy giữ chính xác mã định danh lượt cho các lần chờ CLI. Khởi động lại worker, thời gian chờ kết nối lại hết hạn và khởi động lại bộ điều khiển không bảo đảm khôi phục thực thi đang hoạt động.

Chỉ dùng Tải lại gốc cho các tích hợp cung cấp nó, và hiểu rằng nó có thể thay thế lịch sử đang hiển thị thay vì tạo lại mọi dòng chỉ có trong Garcon.

## Sửa xác thực {#authentication-repair}

Thay đổi thông tin xác thực thu hồi các token trình duyệt cũ. Hãy đăng nhập lại trên các thiết bị khác. Nếu độ bền lưu trữ chưa chắc chắn hoặc tệp xác thực bị hỏng, hãy kiểm tra tình trạng hệ thống tệp và quyền, rồi giải quyết vấn đề lưu trữ và khởi động lại; đừng tắt xác thực để lách trạng thái bị từ chối truy cập (fail closed).

Đăng xuất không dừng công việc. Một yêu cầu mạng đăng xuất thất bại có thể gỡ quyền truy cập cục bộ mà không xác nhận việc thu hồi trên máy chủ. Hãy đóng các tab và xóa dữ liệu trình duyệt trên một máy tính dùng chung; xem [Bảo mật](/vi/security/).

## Lưu bị xung đột {#a-save-conflicts}

Một trình soạn thảo, tác nhân hoặc terminal khác có thể đã thay đổi tệp kể từ khi nó được mở. Hãy đọc bản sửa đổi hiện tại, so sánh với bản nháp của bạn và chủ động xử lý các khác biệt. Đừng cho rằng thử lại nghĩa là ghi đè an toàn. Việc khôi phục trên trình duyệt có thể giữ bản nháp, nhưng hãy lưu công việc quan trọng trước khi xóa bộ nhớ cục bộ.

## Câu hỏi thường gặp {#common-questions}

**Garcon có đồng bộ kho mã giữa các máy không?** Không. Hãy tự clone, gắn hoặc đồng bộ chúng. Các đường dẫn giống hệt nhau trên hai trình thực thi là những danh tính hệ thống tệp riêng biệt.

**Tôi có thể tiếp tục làm việc với một worker ngoại tuyến không?** Nội dung không gian làm việc đã lưu vẫn hiển thị, nhưng thực thi mới cần trạng thái sẵn sàng. Một số công việc gốc tiếp tục trong thời gian mất kết nối tạm thời; đó không phải quy trình làm việc hoàn toàn ngoại tuyến hay hàng đợi công việc bền vững.

**Nhiều người có thể dùng chung một bản cài đặt không?** Mô hình tài khoản hiện tại là một người dùng. Đừng coi thông tin xác thực dùng chung là các tài khoản được cô lập hay quyền của trình thực thi là kiểm soát truy cập theo từng người.

**Chuyển một cuộc trò chuyện có chuyển tệp của nó không?** Không. Việc chủ động bàn giao thay đổi ngữ cảnh thực thi; hãy chuẩn bị thư mục đích và bộ công cụ trước.
